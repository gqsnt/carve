//! Track the server separately from the ephemeral PostgreSQL process tree.
//! Linux RSS includes shared mappings. Also give PSS and the sum of each
//! postmaster/child's individual high-water mark, not a simultaneous peak.
use anyhow::Result;

#[cfg(target_os = "linux")]
mod procfs {
    use super::*;
    use anyhow::Context;
    use std::{fs::read_to_string, path::PathBuf};
    fn kib(status: &str, key: &str) -> Result<u64> {
        Ok(status
            .lines()
            .find_map(|s| s.strip_prefix(key))
            .and_then(|s| s.split_ascii_whitespace().next())
            .context("missing /proc RSS field")?
            .parse()?)
    }
    fn pair(pid: &str) -> Result<(u64, u64)> {
        let status = read_to_string(format!("/proc/{pid}/status"))?;
        Ok((kib(&status, "VmRSS:")?, kib(&status, "VmHWM:")?))
    }
    pub fn memory() -> Result<(u64, u64)> {
        pair("self")
    }
    pub fn virtual_size() -> Result<u64> {
        kib(&read_to_string("/proc/self/status")?, "VmSize:")
    }
    pub fn daemon() -> Result<[u64; 3]> {
        let root = PathBuf::from(std::env::var("PGHOST")?);
        let info = read_to_string(root.join("data/postmaster.pid"))?;
        let parent = info
            .lines()
            .next()
            .context("postmaster PID")?
            .parse::<u32>()?
            .to_string();
        let children = read_to_string(format!("/proc/{parent}/task/{parent}/children"))?;
        let mut stats = [0; 3];
        for pid in std::iter::once(parent.as_str()).chain(children.split_whitespace()) {
            // Short-lived vacuum workers can exit between reading children
            // and sampling the status files. Only ignore a confirmed exit.
            let sample = (|| -> Result<_> {
                let (rss, hwm) = pair(pid)?;
                let pss = kib(
                    &read_to_string(format!("/proc/{pid}/smaps_rollup"))?,
                    "Pss:",
                )?;
                Ok((rss, hwm, pss))
            })();
            let (rss, hwm, pss) = match sample {
                Err(_)
                    if pid != parent
                        && !std::path::Path::new(&format!("/proc/{pid}")).try_exists()? =>
                {
                    continue;
                }
                other => other?,
            };
            stats[0] += rss;
            stats[1] += hwm;
            stats[2] += pss;
        }
        Ok(stats)
    }
}
#[cfg(target_os = "linux")]
pub use procfs::{daemon, memory, virtual_size};
#[cfg(not(target_os = "linux"))]
pub fn memory() -> Result<(u64, u64)> {
    anyhow::bail!("requires Linux procfs")
}
#[cfg(not(target_os = "linux"))]
pub fn daemon() -> Result<[u64; 3]> {
    anyhow::bail!("requires Linux procfs")
}

#[cfg(not(target_os = "linux"))]
pub fn virtual_size() -> Result<u64> {
    anyhow::bail!("requires Linux procfs")
}
