use crate::bytes::Bytes;
use anyhow::{Context, Result, bail, ensure};
use carve_bsp::{Bsp, lump};
use flate2::read::DeflateDecoder;
use lzma_rust2::LzmaReader;
use std::{
    collections::{HashMap, HashSet},
    fs::File,
    io::{Read, Seek, SeekFrom},
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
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
    pub recovered: usize,
    pub truncated_bytes: u64,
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
    has_packed_models: bool,
    has_packed_textures: bool,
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
            if matches!(entry.source, Source::Pak { method: 14, .. }) {
                self.has_packed_models |= name.ends_with(".vvd");
                self.has_packed_textures |= name.ends_with(".vtf");
            }
            self.entries.entry(name.into()).or_insert(entry);
        } else {
            self.invalid += 1;
        }
        Ok(())
    }
}

struct Mount {
    installed: bool,
    index: Index,
    media: Mutex<Media>,
}

#[derive(Default)]
pub struct Assets {
    mounts: Vec<Arc<Mount>>,
    pub stats: AssetStats,
}

fn at(file: &mut File, offset: u64, len: usize) -> Result<Vec<u8>> {
    ensure!(len <= MAX_ASSET, "asset exceeds budget");
    file.seek(SeekFrom::Start(offset))?;
    let mut data = vec![0; len];
    file.read_exact(&mut data)?;
    Ok(data)
}

fn vpk_index(tree: &[u8], start: u32, wanted: Option<&HashSet<String>>) -> Result<Index> {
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
                if let Some(paths) = wanted
                    && !normalize(&key).is_some_and(|s| paths.contains(&s))
                {
                    continue;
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

// A partial download can end in the middle of a ZIP member with no
// central directory. Follow a contiguous chain of local headers only.
// Do not scan for magic inside compressed data or guess stream lengths.
// As with normal members, decoding verifies size and CRC before use.
fn pak_prefix(file: &mut (impl Read + Seek), base: u64, len: u64) -> Result<Index> {
    let mut index = Index::default();
    let mut offset = 0u64;
    let mut name = [0u8; 1024];
    for _ in 0..65535 {
        if offset + 30 > len {
            break;
        }
        file.seek(SeekFrom::Start(base + offset))?;
        let mut header = [0; 30];
        file.read_exact(&mut header)?;
        let mut r = Bytes(&header);
        if r.take(4)? != b"PK\x03\x04" {
            break;
        }
        r.take(2)?;
        let flags = r.word()?;
        let method = r.word()?;
        r.take(4)?;
        let crc = r.dword()?;
        let compressed = r.dword()?;
        let size = r.dword()?;
        let n = usize::from(r.word()?);
        let extra = u64::from(r.word()?);
        let next = offset + 30 + n as u64 + extra + u64::from(compressed);
        if flags & 9 != 0 || next > len || n == 0 || n > name.len() {
            break;
        }
        let key = &mut name[..n];
        file.read_exact(key)?;
        if !key.ends_with(b"/") {
            if let Ok(path) = std::str::from_utf8(key) {
                index.add(
                    path,
                    Entry {
                        crc,
                        offset: u32::try_from(offset)?,
                        len: size,
                        source: Source::Pak { method, compressed },
                    },
                )?;
            } else {
                index.invalid += 1;
            }
        }
        offset = next;
    }
    ensure!(
        !index.entries.is_empty(),
        "no complete ZIP members before truncation"
    );
    Ok(index)
}

fn zip_reader(compressed: &[u8], size: usize) -> Result<LzmaReader<&[u8]>> {
    // ZIP method 14 prefixes the raw range-coded stream with the
    // encoder version, property length, lc/lp/pb and dictionary.
    let mut r = Bytes(compressed);
    r.word()?;
    ensure!(r.word()? == 5, "invalid ZIP LZMA properties");
    let props = r.take(1)?[0];
    let dict = r.dword()?;
    ensure!(dict <= MAX_ASSET as u32, "oversized ZIP dictionary");
    Ok(LzmaReader::new_with_props(
        r.0,
        size as u64,
        props,
        dict,
        None,
    )?)
}

struct Member {
    method: u16,
    payload: Vec<u8>,
    len: usize,
    crc: u32,
}

impl Member {
    fn decode(self) -> Result<Vec<u8>> {
        let data = unpack(self.method, self.payload, self.len)?;
        ensure!(crc32fast::hash(&data) == self.crc, "CRC32 mismatch");
        Ok(data)
    }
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
            let mut reader = zip_reader(&compressed, size)?;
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
        self.mounts.push(Arc::new(Mount {
            installed: matches!(media, Media::Vpk { .. }),
            media: Mutex::new(media),
            index,
        }));
        Ok(())
    }

    pub fn mount_bsp(&mut self, path: &Path) -> Result<()> {
        let mut map = File::open(path)?;
        let bsp = Bsp::new(&mut map)?;
        let range = bsp.header().pak_prefix()?;
        let missing = bsp.header().lumps[lump::PAK].range().end - range.end;
        self.pak(map, range, missing)
    }

    /// The local cooker retains a validated archive range with the BSP digest.
    /// A cache hit needs the ZIP directory, never a second BSP parse.
    pub fn mount_pak(
        &mut self,
        path: &Path,
        range: std::ops::Range<u64>,
        missing: u64,
    ) -> Result<()> {
        self.pak(File::open(path)?, range, missing)
    }

    fn pak(&mut self, mut map: File, range: std::ops::Range<u64>, missing: u64) -> Result<()> {
        ensure!(
            range.start <= range.end
                && range.end <= map.metadata()?.len()
                && range.end <= 2 * u64::from(u32::MAX)
                && missing <= u64::from(u32::MAX),
            "invalid pakfile extent"
        );
        if range.is_empty() {
            return Ok(());
        }
        let base = range.start;
        let len = range.end - range.start;
        let index = if missing == 0 {
            pak_index(&mut map, base, len)?
        } else {
            pak_prefix(&mut map, base, len)?
        };
        let count = index.entries.len();
        self.mount(Media::Pak { map, base, len }, index)?;
        if missing != 0 {
            self.stats.truncated_bytes += missing;
            self.stats.recovered += count;
        }
        Ok(())
    }

    pub fn mount_vpk(&mut self, path: &Path) -> Result<()> {
        self.mount_filtered(path, None)
    }
    fn mount_filtered(&mut self, path: &Path, wanted: Option<&HashSet<String>>) -> Result<()> {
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
        let index = vpk_index(&tree, start as u32, wanted)?;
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
        self.install(root, None)
    }
    /// In a cooked scene the complete reference set is known. Discard
    /// unrelated index entries without changing mount priority.
    pub fn mount_references<'a>(
        &mut self,
        root: &Path,
        paths: impl Iterator<Item = &'a str>,
    ) -> Result<()> {
        let missing: HashSet<_> = paths
            .filter(|s| !self.contains(s))
            .filter_map(normalize)
            .collect();
        if missing.is_empty() {
            return Ok(());
        }
        self.install(root, Some(&missing))
    }
    /// Priority order is also part of a locally cooked scene's source hash.
    pub const GAME_PACKS: [&'static str; 3] = [
        "cstrike/cstrike_pak_dir.vpk",
        "hl2/hl2_textures_dir.vpk",
        "hl2/hl2_misc_dir.vpk",
    ];
    fn install(&mut self, root: &Path, wanted: Option<&HashSet<String>>) -> Result<()> {
        for name in Self::GAME_PACKS {
            let path = root.join(name);
            if path.is_file() {
                self.mount_filtered(&path, wanted)
                    .with_context(|| path.display().to_string())?;
            }
        }
        Ok(())
    }

    pub(crate) fn compressed_models(&self) -> bool {
        self.mounts.iter().any(|m| m.index.has_packed_models)
    }
    /// Drop map-local overrides for effects that belong to the installation.
    pub fn installed(&self) -> Self {
        let mut files = self.fork();
        files.mounts.retain(|m| m.installed);
        files
    }
    pub fn fork(&self) -> Self {
        Self {
            mounts: self.mounts.clone(),
            stats: AssetStats::default(),
        }
    }
    fn account(&mut self, stats: AssetStats) {
        self.stats.pak_hits += stats.pak_hits;
        self.stats.vpk_hits += stats.vpk_hits;
        self.stats.misses += stats.misses;
        self.stats.compressed_bytes += stats.compressed_bytes;
        self.stats.decoded_bytes += stats.decoded_bytes;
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
        let Some(member) = self.member(raw, limit)? else {
            return Ok(None);
        };
        let bytes = member.decode()?;
        self.stats.decoded_bytes += bytes.len() as u64;
        Ok(Some(bytes))
    }

    pub fn surface(&mut self, path: &str, frame: u16, limit: u32) -> Result<crate::vtf::Vtf> {
        use crate::vtf::Vtf;
        let m = self.member(path, MAX_ASSET)?.context("missing texture")?;
        let size = m.len;
        let layer = if m.method == 14 && size >= 1024 * 1024 {
            Vtf::read_surface(zip_reader(&m.payload, size)?, size, m.crc, frame, limit)?
        } else {
            let v = Vtf::parse(m.decode()?)?;
            let first = v.at_most(limit);
            let frame = frame.min(v.frames() - 1);
            v.into_surface(first, frame)?
        };
        self.stats.decoded_bytes += size as u64;
        Ok(layer)
    }

    fn member(&mut self, raw: &str, limit: usize) -> Result<Option<Member>> {
        let key = normalize(raw).context("invalid asset path")?;
        for m in &mut self.mounts {
            let Some(&e) = m.index.entries.get(key.as_str()) else {
                continue;
            };
            ensure!(e.len as usize <= MAX_ASSET.min(limit), "oversized member");
            let offset = u64::from(e.offset);
            // Parallel readers share the directory and serialize
            // only the seek and read. Inflation happens after unlock.
            let mut media = m
                .media
                .lock()
                .map_err(|_| anyhow::anyhow!("archive reader unavailable"))?;
            let (method, payload, len) = match (e.source, &mut *media) {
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
                    (method, data, e.len as usize)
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
                    let len = data.len();
                    (0, data, len)
                }
                _ => bail!("inconsistent archive index"),
            };
            ensure!(len <= limit.min(MAX_ASSET), "oversized member with preload");
            return Ok(Some(Member {
                method,
                payload,
                len,
                crc: e.crc,
            }));
        }
        self.stats.misses += 1;
        Ok(None)
    }
}

impl Assets {
    pub(crate) fn compressed_textures(&self) -> bool {
        self.mounts.iter().any(|m| m.index.has_packed_textures)
    }
    /// Range coding dominates the cost of large LZMA entries.
    pub(crate) fn expansion_cost(&self, path: &str) -> usize {
        for m in &self.mounts {
            if let Some(e) = m.index.entries.get(path) {
                return match e.source {
                    Source::Pak {
                        method: 14,
                        compressed,
                    } => compressed as usize + (e.len as usize) / 16,
                    _ => 0,
                };
            }
        }
        0
    }

    /// Exact pre-inflation budget for a virtual path. Split VPK entries
    /// include any bytes stored in the directory.
    pub fn byte_len(&self, raw: &str) -> Option<usize> {
        let key = normalize(raw)?;
        let e = self
            .mounts
            .iter()
            .find_map(|m| m.index.entries.get(key.as_str()))?;
        let extra = if let Source::Vpk { extra, .. } = e.source {
            usize::from(extra)
        } else {
            0
        };
        (e.len as usize).checked_add(extra)
    }

    /// Keep a strict limit on objects in flight. One slot per reader lets a
    /// short decode overlap a longer one. Consume in original order.
    pub(crate) fn ordered<K: Sync, T: Send>(
        &mut self,
        names: &[K],
        limit: usize,
        load: impl Fn(&mut Self, &K) -> T + Sync,
        mut visit: impl FnMut(&mut Self, usize, T) -> Result<()>,
    ) -> Result<()> {
        use std::{sync::mpsc, thread};
        let workers = if names.len() >= 8 && limit > 1 {
            thread::available_parallelism()
                .map_or(0, usize::from)
                .saturating_sub(1)
                .min(limit)
        } else {
            0
        };
        if workers < 2 {
            for (index, name) in names.iter().enumerate() {
                let item = load(self, name);
                visit(self, index, item)?;
            }
            return Ok(());
        }
        thread::scope(|scope| {
            let mut inputs = Vec::with_capacity(workers);
            let load = &load;
            for slot in 0..workers {
                let mut reader = self.fork();
                let (send, recv) = mpsc::sync_channel(1);
                inputs.push(recv);
                thread::Builder::new()
                    .name(format!("asset-{slot}"))
                    .spawn_scoped(scope, move || {
                        for index in (slot..names.len()).step_by(workers) {
                            let result = load(&mut reader, &names[index]);
                            let counts = std::mem::take(&mut reader.stats);
                            if send.send((counts, result)).is_err() {
                                break;
                            }
                        }
                    })?;
            }
            for index in 0..names.len() {
                let (counts, item) = inputs[index % workers]
                    .recv()
                    .context("asset worker stopped")?;
                self.account(counts);
                visit(self, index, item)?;
            }
            Ok(())
        })
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn readers_consume_in_order_and_cancel_on_sink_error() -> Result<()> {
        let mut a = Assets::default();
        let jobs: Vec<_> = (0..51).collect();
        let load = |a: &mut Assets, &n: &usize| {
            a.stats.pak_hits += 1;
            n * n
        };
        let mut seen = 0;
        a.ordered(&jobs, 3, load, |a, i, v| {
            assert_eq!(seen, i);
            assert_eq!(v, i * i);
            seen += 1;
            assert_eq!(a.stats.pak_hits, seen);
            Ok(())
        })?;
        assert_eq!(seen, jobs.len());
        let err = a
            .ordered(&jobs, 3, load, |_, i, _| {
                ensure!(i < 3, "test stop");
                Ok(())
            })
            .unwrap_err();
        assert_eq!(err.to_string(), "test stop");
        Ok(())
    }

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
            assert!(vpk_index(&data[..n], 12, None).is_err());
        }
        let index = vpk_index(&data, 12, None)?;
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

    #[test]
    fn truncated_zip_stops_at_first_incomplete_or_unsized_member() -> Result<()> {
        use std::io::Cursor;
        let entry = |name: &[u8; 2]| {
            let mut r = vec![0; 30];
            r[..4].copy_from_slice(b"PK\x03\x04");
            r[18] = 3;
            r[22] = 3;
            r[26] = 2;
            r.extend(name);
            r.extend(b"xyz");
            r
        };
        let mut bytes = entry(b"a1");
        bytes.extend(entry(b"b2"));
        bytes.extend(entry(b"c3"));
        for len in 0..bytes.len() {
            let index = pak_prefix(&mut Cursor::new(&bytes[..len]), 0, len as u64);
            if len < 35 {
                assert!(index.is_err());
            } else {
                assert_eq!(index?.entries.len(), len / 35);
            }
        }
        bytes[35 + 6] = 8;
        let index = pak_prefix(&mut Cursor::new(&bytes), 0, bytes.len() as u64)?;
        assert_eq!(index.entries.len(), 1);
        assert!(index.entries.contains_key("a1"));
        Ok(())
    }
}
