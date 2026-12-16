//! Opt-in, local-only panic metadata. Never include a panic payload,
//! command line, stack, addresses, user paths, configuration or chat.
use std::{
    fs::OpenOptions,
    io::{self, Write},
    path::Path,
    time::SystemTime,
};

pub fn install(profile: &carve_client::config::Profile) {
    if !profile.data.diagnostics {
        return;
    }
    let path = profile.resolve(Path::new("carve-diag.zip"));
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let location = info.location().map_or_else(
            || "unknown".to_owned(),
            |l| {
                let file = l.file().rsplit(['/', '\\']).next().unwrap_or("unknown");
                format!("{file}:{}:{}", l.line(), l.column())
            },
        );
        if let Err(e) = save(&path, &location) {
            eprintln!("Could not save diagnostics  {e}");
        } else {
            eprintln!("Saved a local carve-diag.zip beside the profile");
        }
        previous(info);
    }));
}

fn save(path: &Path, location: &str) -> io::Result<()> {
    let stamp = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    let report = format!(
        "Carve client {}\nOS {}\nArchitecture {}\nDebug assertions {}\nAudio {}\nUTC seconds {}\nPanic site {}\n",
        env!("CARGO_PKG_VERSION"),
        std::env::consts::OS,
        std::env::consts::ARCH,
        cfg!(debug_assertions),
        cfg!(feature = "audio"),
        stamp,
        location
    );
    let bytes = archive(report.as_bytes());
    // An earlier report is evidence and may also be a user-owned symlink.
    let mut file = OpenOptions::new().create_new(true).write(true).open(path)?;
    file.write_all(&bytes)?;
    file.sync_all()
}

// A single stored ZIP entry keeps this failure path independent of codecs.
fn archive(data: &[u8]) -> Vec<u8> {
    let name = b"diagnostic.txt";
    let size = data.len() as u32;
    let mut common = Vec::new();
    for x in [20u16, 0, 0, 0, 33] {
        common.extend(x.to_le_bytes());
    }
    for x in [crc32fast::hash(data), size, size] {
        common.extend(x.to_le_bytes());
    }
    common.extend((name.len() as u16).to_le_bytes());
    common.extend([0; 2]);
    let mut zip = Vec::with_capacity(data.len() + 144);
    zip.extend(b"PK\x03\x04");
    zip.extend(&common);
    zip.extend(name);
    zip.extend(data);
    let offset = zip.len() as u32;
    zip.extend(b"PK\x01\x02");
    zip.extend(20u16.to_le_bytes());
    zip.extend(&common);
    zip.extend([0; 14]);
    zip.extend(name);
    let len = zip.len() as u32 - offset;
    zip.extend(b"PK\x05\x06");
    for x in [0u16, 0, 1, 1] {
        zip.extend(x.to_le_bytes());
    }
    zip.extend(len.to_le_bytes());
    zip.extend(offset.to_le_bytes());
    zip.extend([0; 2]);
    zip
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn bounded_zip_with_valid_crc_and_no_overwrite() -> io::Result<()> {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/test-data");
        std::fs::create_dir_all(&dir)?;
        let path = dir.join(format!("diagnostic-{}.zip", std::process::id()));
        save(&path, "driver.rs:42:1")?;
        assert!(save(&path, "retry").is_err());
        let zip = std::fs::read(path)?;
        assert_eq!(&zip[..4], b"PK\x03\x04");
        let entry = &zip[zip.len() - 22..];
        assert_eq!(&entry[..4], b"PK\x05\x06");
        let offset = u32::from_le_bytes(entry[16..20].try_into().unwrap()) as usize;
        assert_eq!(&zip[offset..offset + 4], b"PK\x01\x02");
        let report = &zip[44..offset];
        assert_eq!(crc32fast::hash(report).to_le_bytes(), zip[14..18]);
        assert!(String::from_utf8_lossy(report).ends_with("driver.rs:42:1\n"));
        Ok(())
    }
}
