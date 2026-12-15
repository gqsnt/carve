//! Optional private cache for decompressed gameplay lumps. Caching never
//! bypasses BSP range checks or downstream validation. Both the compressed
//! input and cached output participate in the lookup and integrity checks.
use crate::directory::{ReadStats, decompress};
use anyhow::{Result, ensure};
use std::{
    fs::{self, File},
    hash::{DefaultHasher, Hasher},
    io::{ErrorKind, Read, Write},
    path::Path,
    sync::atomic::{AtomicU64, Ordering},
};

fn load(path: &Path, id: u64, expected: usize) -> Result<Option<Vec<u8>>> {
    let mut f = match File::open(path) {
        Ok(f) => f,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.into()),
    };
    let meta = f.metadata()?;
    ensure!(
        meta.is_file() && meta.len() == expected as u64 + 16,
        "invalid cache size"
    );
    let mut header = [0; 16];
    f.read_exact(&mut header)?;
    ensure!(
        &header[..4] == b"CVL1" && header[4..12] == id.to_le_bytes(),
        "stale lump cache"
    );
    let mut data = vec![0; expected];
    f.read_exact(&mut data)?;
    ensure!(
        header[12..] == crc32fast::hash(&data).to_le_bytes(),
        "invalid cache checksum"
    );
    Ok(Some(data))
}

fn save(dir: &Path, path: &Path, id: u64, data: &[u8]) -> Result<()> {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    fs::create_dir_all(dir)?;
    let temp = dir.join(format!(
        "{id:016x}-{}-{}.part",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    let mut f = File::create_new(&temp)?;
    let result = (|| -> Result<()> {
        f.write_all(b"CVL1")?;
        f.write_all(&id.to_le_bytes())?;
        f.write_all(&crc32fast::hash(data).to_le_bytes())?;
        f.write_all(data)?;
        drop(f);
        fs::rename(&temp, path)?;
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(temp);
    }
    result
}

pub(super) fn expand(
    dir: &Path,
    raw: &[u8],
    expected: u32,
    stats: &mut ReadStats,
) -> Result<Vec<u8>> {
    let mut hash = DefaultHasher::new();
    hash.write(&expected.to_le_bytes());
    hash.write(raw);
    let id = hash.finish();
    let path = dir.join(format!("{id:016x}.cvl"));
    match load(&path, id, expected as usize) {
        Ok(Some(data)) => {
            stats.cache_hits += 1;
            stats.cache_bytes += data.len() as u64 + 16;
            return Ok(data);
        }
        Ok(None) => {}
        Err(_) => stats.cache_errors += 1,
    }
    let data = decompress(raw, expected)?;
    if save(dir, &path, id, &data).is_err() {
        stats.cache_errors += 1;
    } else {
        stats.cache_writes += 1;
    }
    Ok(data)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn cached_data_checks_input_id_payload_size_and_crc() -> Result<()> {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/test-data")
            .join(format!("lump-cache-{}", std::process::id()));
        let path = dir.join("item.cvl");
        save(&dir, &path, 7, b"abc")?;
        assert_eq!(load(&path, 7, 3)?.as_deref(), Some(b"abc".as_slice()));
        assert!(load(&path, 8, 3).is_err());
        assert!(load(&path, 7, 4).is_err());
        let mut raw = fs::read(&path)?;
        raw[18] ^= 1;
        fs::write(&path, raw)?;
        assert!(load(&path, 7, 3).is_err());
        fs::remove_file(path)?;
        fs::remove_dir(dir)?;
        Ok(())
    }
}
