use crate::bytes::Bytes;
use anyhow::{Context, Result, bail, ensure};
use carve_bsp::{Bsp, lump};
use flate2::read::DeflateDecoder;
use lzma_rust2::LzmaReader;
use std::{
    collections::HashMap,
    fs::File,
    io::{Read, Seek, SeekFrom},
    path::{Path, PathBuf},
};

const MAX_ASSET: usize = 64 * 1024 * 1024;
const MAX_INDEX: usize = 16 * 1024 * 1024;
const INLINE: u16 = 0x7fff;

pub fn normalize(raw: &str) -> Option<String> {
    let raw = raw.trim();
    if raw.len() > 1024
        || raw.contains([':', '\0'])
        || raw.starts_with(['/', '\\'])
        || raw.chars().any(|c| c.is_control())
    {
        return None;
    }
    let mut name = String::with_capacity(raw.len());
    for part in raw.split(['/', '\\']) {
        if part == ".." {
            return None;
        }
        if part.is_empty() || part == "." {
            continue;
        }
        if !name.is_empty() {
            name.push('/');
        }
        name.push_str(part);
    }
    name.make_ascii_lowercase();
    (!name.is_empty()).then_some(name)
}

#[derive(Default, Debug, Clone, Copy)]
pub struct AssetStats {
    pub indexed: usize,
    pub invalid_paths: usize,
    pub pak_hits: usize,
    pub vpk_hits: usize,
    pub misses: usize,
    pub compressed_bytes: u64,
    pub decoded_bytes: u64,
}

#[derive(Debug, Clone, Copy)]
struct Entry {
    crc: u32,
    offset: u32,
    len: u32,
    source: Source,
}
#[derive(Debug, Clone, Copy)]
enum Source {
    Pak {
        method: u16,
        compressed: u32,
    },
    Vpk {
        archive: u16,
        extra: u16,
        preload: u32,
    },
}

enum Media {
    Vpk {
        directory: File,
        prefix: PathBuf,
        splits: HashMap<u16, File>,
        inline: u64,
    },
    Pak {
        map: File,
        base: u64,
        len: u64,
    },
}

#[derive(Default)]
struct Index {
    entries: HashMap<Box<str>, Entry>,
    invalid: usize,
    bytes: usize,
}

impl Index {
    fn add(&mut self, raw: &str, entry: Entry) -> Result<()> {
        self.bytes += raw.len();
        ensure!(
            self.bytes <= 32 * 1024 * 1024 && self.entries.len() < 262144,
            "archive path expansion"
        );
        if let Some(name) = normalize(raw) {
            self.entries.entry(name.into()).or_insert(entry);
        } else {
            self.invalid += 1;
        }
        Ok(())
    }
}

struct Mount {
    index: Index,
    media: Media,
}

#[derive(Default)]
pub struct Assets {
    mounts: Vec<Mount>,
    pub stats: AssetStats,
}

fn at(file: &mut File, offset: u64, len: usize) -> Result<Vec<u8>> {
    ensure!(len <= MAX_ASSET, "asset exceeds budget");
    file.seek(SeekFrom::Start(offset))?;
    let mut data = vec![0; len];
    file.read_exact(&mut data)?;
    Ok(data)
}

fn vpk_index(tree: &[u8], start: u32) -> Result<Index> {
    let mut r = Bytes(tree);
    let mut index = Index::default();
    loop {
        let ext = r.c_str()?;
        if ext.is_empty() {
            break;
        }
        loop {
            let path = r.c_str()?;
            if path.is_empty() {
                break;
            }
            loop {
                let name = r.c_str()?;
                if name.is_empty() {
                    break;
                }
                let crc = r.dword()?;
                let extra = r.word()?;
                let archive = r.word()?;
                let offset = r.dword()?;
                let len = r.dword()?;
                ensure!(r.word()? == 0xffff, "bad VPK terminator");
                let preload = start + (tree.len() - r.0.len()) as u32;
                r.take(usize::from(extra))?;
                let mut key = if path == " " {
                    name.to_owned()
                } else {
                    format!("{path}/{name}")
                };
                if ext != " " {
                    key.push('.');
                    key.push_str(ext);
                }
                index.add(
                    &key,
                    Entry {
                        crc,
                        offset,
                        len,
                        source: Source::Vpk {
                            archive,
                            extra,
                            preload,
                        },
                    },
                )?;
            }
        }
    }
    Ok(index)
}

fn pak_index(file: &mut File, base: u64, len: u64) -> Result<Index> {
    // ZIP central directory offsets are relative to the BSP pakfile lump.
    let tail = len.min(65535 + 22);
    let data = at(file, base + len - tail, tail as usize)?;
    let end = data
        .windows(4)
        .rposition(|w| w == b"PK\x05\x06")
        .context("missing ZIP directory")?;
    let mut r = Bytes(&data[end + 4..]);
    ensure!(r.dword()? == 0, "split ZIP");
    let count = r.word()?;
    ensure!(r.word()? == count, "mismatched ZIP counts");
    let size = r.dword()? as usize;
    let offset = u64::from(r.dword()?);
    let comment = r.word()? as usize;
    r.take(comment)?;
    ensure!(
        size <= MAX_INDEX && offset + size as u64 <= len - tail + end as u64,
        "ZIP directory outside lump"
    );
    let data = at(file, base + offset, size)?;
    let mut r = Bytes(&data);
    let mut index = Index::default();
    for _ in 0..count {
        ensure!(r.take(4)? == b"PK\x01\x02", "invalid ZIP directory entry");
        r.take(4)?;
        let flags = r.word()?;
        let method = r.word()?;
        r.take(4)?;
        let crc = r.dword()?;
        let compressed = r.dword()?;
        let size = r.dword()?;
        let name_len = r.word()?;
        let extra = r.word()?;
        let comment = r.word()?;
        r.take(8)?;
        let local = r.dword()?;
        let raw = r.take(usize::from(name_len))?;
        r.take(usize::from(extra) + usize::from(comment))?;
        if raw.ends_with(b"/") {
            continue;
        }
        ensure!(
            flags & 1 == 0 && u64::from(local) + 30 + u64::from(compressed) <= offset,
            "invalid ZIP entry range or flags"
        );
        if let Ok(name) = std::str::from_utf8(raw) {
            index.add(
                name,
                Entry {
                    crc,
                    offset: local,
                    len: size,
                    source: Source::Pak { method, compressed },
                },
            )?;
        } else {
            index.invalid += 1;
        }
    }
    Ok(index)
}

fn unpack(method: u16, compressed: Vec<u8>, size: usize) -> Result<Vec<u8>> {
    ensure!(size <= MAX_ASSET, "oversized ZIP member");
    let mut out = vec![];
    match method {
        0 => out = compressed,
        8 => {
            DeflateDecoder::new(compressed.as_slice())
                .take(size as u64 + 1)
                .read_to_end(&mut out)?;
        }
        14 => {
            // ZIP method 14 prefixes the raw range-coded stream with the
            // encoder version, property length, lc/lp/pb and dictionary.
            let mut r = Bytes(&compressed);
            r.word()?;
            ensure!(r.word()? == 5, "invalid ZIP LZMA properties");
            let props = r.take(1)?[0];
            let dict = r.dword()?;
            ensure!(dict <= MAX_ASSET as u32, "oversized ZIP dictionary");
            let mut reader = LzmaReader::new_with_props(r.0, size as u64, props, dict, None)?;
            out.resize(size, 0);
            reader.read_exact(&mut out)?;
        }
        other => bail!("unsupported ZIP method {other}"),
    }
    ensure!(out.len() == size, "ZIP size mismatch");
    Ok(out)
}

impl Assets {
    fn mount(&mut self, media: Media, index: Index) -> Result<()> {
        ensure!(self.mounts.len() < 16, "too many archives");
        self.stats.invalid_paths += index.invalid;
        self.stats.indexed += index.entries.len();
        self.mounts.push(Mount { media, index });
        Ok(())
    }

    pub fn mount_bsp(&mut self, path: &Path) -> Result<()> {
        let mut map = File::open(path)?;
        let l = Bsp::new(&mut map)?.header().checked(lump::PAK)?;
        if l.size == 0 {
            return Ok(());
        }
        let base = u64::from(l.offset);
        let len = u64::from(l.size);
        let index = pak_index(&mut map, base, len)?;
        self.mount(Media::Pak { map, base, len }, index)
    }

    pub fn mount_vpk(&mut self, path: &Path) -> Result<()> {
        let mut directory = File::open(path)?;
        let header = at(&mut directory, 0, 12)?;
        let mut r = Bytes(&header);
        ensure!(r.dword()? == 0x55aa1234, "invalid VPK signature");
        let start = match r.dword()? {
            1 => 12,
            2 => 28,
            n => bail!("unsupported VPK version {n}"),
        };
        let size = r.dword()? as usize;
        ensure!(size <= MAX_INDEX, "VPK tree exceeds budget");
        let tree = at(&mut directory, start, size)?;
        let index = vpk_index(&tree, start as u32)?;
        let stem = path
            .file_stem()
            .and_then(|s| s.to_str())
            .context("invalid VPK path")?;
        let prefix = path.with_file_name(stem.strip_suffix("_dir").unwrap_or(stem));
        self.mount(
            Media::Vpk {
                directory,
                prefix,
                splits: HashMap::new(),
                inline: start + size as u64,
            },
            index,
        )
    }

    /// The map is mounted first, followed by installed game and base packs.
    /// No arbitrary loose-file access through a material name.
    pub fn mount_game(&mut self, root: &Path) -> Result<()> {
        for name in [
            "cstrike/cstrike_pak_dir.vpk",
            "hl2/hl2_textures_dir.vpk",
            "hl2/hl2_misc_dir.vpk",
        ] {
            let path = root.join(name);
            if path.is_file() {
                self.mount_vpk(&path)
                    .with_context(|| path.display().to_string())?;
            }
        }
        Ok(())
    }

    pub fn contains(&self, raw: &str) -> bool {
        normalize(raw).is_some_and(|s| {
            self.mounts
                .iter()
                .any(|m| m.index.entries.contains_key(s.as_str()))
        })
    }

    pub fn paths(&self) -> impl Iterator<Item = &str> {
        self.mounts
            .iter()
            .flat_map(|m| m.index.entries.keys().map(AsRef::as_ref))
    }

    pub fn get(&mut self, name: &str) -> Result<Option<Vec<u8>>> {
        self.load(name, MAX_ASSET)
            .with_context(|| format!("reading {name}"))
    }

    pub(crate) fn load(&mut self, raw: &str, limit: usize) -> Result<Option<Vec<u8>>> {
        let key = normalize(raw).context("invalid asset path")?;
        for m in &mut self.mounts {
            let Some(&e) = m.index.entries.get(key.as_str()) else {
                continue;
            };
            ensure!(e.len as usize <= MAX_ASSET.min(limit), "oversized member");
            let offset = u64::from(e.offset);
            let data = match (e.source, &mut m.media) {
                (Source::Pak { method, compressed }, Media::Pak { map, base, len }) => {
                    ensure!(offset + 30 <= *len, "local header outside pakfile");
                    let head = at(map, *base + offset, 30)?;
                    let mut r = Bytes(&head);
                    ensure!(r.take(4)? == b"PK\x03\x04", "invalid local ZIP record");
                    r.take(4)?;
                    ensure!(r.word()? == method, "inconsistent ZIP method");
                    r.take(16)?;
                    let skip = u64::from(r.word()?) + u64::from(r.word()?);
                    let pos = offset + 30 + skip;
                    ensure!(
                        pos + u64::from(compressed) <= *len,
                        "member outside pakfile"
                    );
                    let data = at(map, *base + pos, compressed as usize)?;
                    self.stats.compressed_bytes += u64::from(compressed);
                    self.stats.pak_hits += 1;
                    unpack(method, data, e.len as usize)?
                }
                (
                    Source::Vpk {
                        archive,
                        extra,
                        preload,
                    },
                    Media::Vpk {
                        directory,
                        prefix,
                        splits,
                        inline,
                    },
                ) => {
                    let mut data = at(directory, u64::from(preload), extra as usize)?;
                    if e.len > 0 {
                        let (file, offset) = if archive == INLINE {
                            (directory, *inline + offset)
                        } else {
                            ensure!(
                                archive < 2048
                                    && (splits.contains_key(&archive) || splits.len() < 256),
                                "excessive split archive index"
                            );
                            let file = match splits.entry(archive) {
                                std::collections::hash_map::Entry::Occupied(v) => v.into_mut(),
                                std::collections::hash_map::Entry::Vacant(v) => {
                                    let mut path = prefix.as_os_str().to_os_string();
                                    path.push(format!("_{archive:03}.vpk"));
                                    v.insert(File::open(path)?)
                                }
                            };
                            (file, offset)
                        };
                        file.seek(SeekFrom::Start(offset))?;
                        data.resize(extra as usize + e.len as usize, 0);
                        file.read_exact(&mut data[extra as usize..])?;
                    }
                    self.stats.compressed_bytes += data.len() as u64;
                    self.stats.vpk_hits += 1;
                    data
                }
                _ => bail!("inconsistent archive index"),
            };
            ensure!(crc32fast::hash(&data) == e.crc, "CRC32 mismatch");
            self.stats.decoded_bytes += data.len() as u64;
            return Ok(Some(data));
        }
        self.stats.misses += 1;
        Ok(None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_relative_virtual_paths() {
        for n in ["../bad.vtf", "a\\..\\b", "/path", "d:x", "\0", "."] {
            assert_eq!(normalize(n), None);
        }
        assert_eq!(normalize("A//B\\c.VMT").as_deref(), Some("a/b/c.vmt"));
    }
    #[test]
    fn preload_and_truncations() -> Result<()> {
        let mut data = b"vtf\0materials\0tile\0".to_vec();
        for part in [
            0u32.to_le_bytes().as_slice(),
            &3u16.to_le_bytes(),
            &INLINE.to_le_bytes(),
            &18u32.to_le_bytes(),
            &0u32.to_le_bytes(),
            &0xffffu16.to_le_bytes(),
            b"rgb\0\0\0",
        ] {
            data.extend(part);
        }
        for n in 0..data.len() {
            assert!(vpk_index(&data[..n], 12).is_err());
        }
        let index = vpk_index(&data, 12)?;
        assert!(matches!(
            index.entries["materials/tile.vtf"].source,
            Source::Vpk {
                extra: 3,
                archive: INLINE,
                ..
            }
        ));
        assert!(unpack(14, vec![0; 9], 20).is_err());
        assert!(unpack(0, vec![0; 8], usize::MAX).is_err());
        Ok(())
    }
}
