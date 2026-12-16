use anyhow::Result;
use carve_client::link::Link;
use std::path::Path;

#[cfg(unix)]
mod platform {
    use super::*;
    use anyhow::ensure;
    use std::{
        fs::{DirBuilder, File, OpenOptions},
        os::unix::{
            fs::{DirBuilderExt, FileTypeExt, OpenOptionsExt, PermissionsExt},
            net::UnixDatagram,
        },
        path::PathBuf,
    };
    pub struct Instance {
        socket: UnixDatagram,
        path: PathBuf,
        _lock: File,
    }
    impl Instance {
        pub fn open(profile: &Path, link: Option<Link>) -> Result<Option<Self>> {
            use sha2::{Digest, Sha256};
            let dir = profile.with_file_name(".carve-ipc");
            DirBuilder::new().mode(0o700).recursive(true).create(&dir)?;
            let info = dir.symlink_metadata()?;
            ensure!(
                info.is_dir() && info.permissions().mode() & 0o077 == 0,
                "Carve IPC requires a private profile directory"
            );
            let hash = Sha256::digest(profile.file_name().unwrap_or_default().as_encoded_bytes());
            let stem = format!("{:x}", &hash);
            let path = dir.join(format!("{}.sock", &stem[..16]));
            let lock = OpenOptions::new()
                .create(true)
                .truncate(false)
                .mode(0o600)
                .write(true)
                .open(path.with_extension("lock"))?;
            match lock.try_lock() {
                Ok(()) => {}
                Err(std::fs::TryLockError::WouldBlock) => {
                    let socket = UnixDatagram::unbound()?;
                    socket.set_nonblocking(true)?;
                    let request = link.map_or_else(|| "activate".into(), |l| l.to_string());
                    socket.send_to(request.as_bytes(), path)?;
                    return Ok(None);
                }
                Err(std::fs::TryLockError::Error(e)) => return Err(e.into()),
            }
            // Only the lock holder may reclaim a crashed instance's socket.
            if let Ok(meta) = path.symlink_metadata() {
                ensure!(
                    meta.file_type().is_socket(),
                    "unexpected profile socket path"
                );
                std::fs::remove_file(&path)?;
            }
            let socket = UnixDatagram::bind(&path)?;
            socket.set_nonblocking(true)?;
            Ok(Some(Self {
                socket,
                path,
                _lock: lock,
            }))
        }
        pub fn receive(&self) -> Option<Option<Link>> {
            let mut bytes = [0; Link::MAX_LEN + 1];
            let n = self.socket.recv(&mut bytes).ok()?;
            let s = std::str::from_utf8(&bytes[..n]).ok()?;
            if s == "activate" {
                Some(None)
            } else {
                Some(Some(Link::parse(s).ok()?))
            }
        }
    }
    impl Drop for Instance {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.path);
        }
    }
}
#[cfg(not(unix))]
mod platform {
    use super::*;
    /// Windows named pipe seam. Until a native pipe backend is available,
    /// process the OS invitation in this process only.
    pub struct Instance;
    impl Instance {
        pub fn open(_profile: &Path, _link: Option<Link>) -> Result<Option<Self>> {
            Ok(Some(Self))
        }
        pub fn receive(&self) -> Option<Option<Link>> {
            None
        }
    }
}
pub use platform::Instance;

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    #[test]
    fn forward_link_and_reopen_profile() -> Result<()> {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../target")
            .canonicalize()?
            .join(format!("ipc-{}", std::process::id()));
        let path = dir.join("a.toml");
        let link = Link::parse("carve://v1/watch/127.0.0.1:28111/1024")?;
        let main = Instance::open(&path, None)?.unwrap();
        assert!(Instance::open(&path, Some(link))?.is_none());
        assert_eq!(main.receive(), Some(Some(link)));
        assert_eq!(main.receive(), None);
        drop(main);
        assert!(Instance::open(&path, None)?.is_some());
        std::fs::remove_dir_all(dir)?;
        Ok(())
    }
}
