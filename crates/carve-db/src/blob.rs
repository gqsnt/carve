//! Immutable objects. A database transaction can only point at a completely
//! installed object. A failed transaction can therefore leave an orphan.
use super::*;
use anyhow::{Context, bail};
use std::{
    collections::{HashMap, HashSet},
    fs::{self, File, OpenOptions},
    io::{Read, Write},
    path::{Path, PathBuf},
    sync::Arc,
    sync::atomic::{AtomicU64, Ordering},
};

/// VFY1 has no length prefix. Its positional hash offsets are permanent.
pub const VFY1_PHYSICS_WIDTH: usize = 51;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Kind {
    Ghost,
    Inputs,
    Simulation,
}
impl Kind {
    fn limit(self) -> usize {
        if self == Self::Simulation {
            Revision::LIMIT
        } else {
            MAX_REPLAY
        }
    }
    pub(super) fn ext(self) -> &'static str {
        match self {
            Self::Ghost => "cgh",
            Self::Inputs => "cin",
            Self::Simulation => "cvmap-sim",
        }
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Blob {
    pub kind: Kind,
    pub sha256: Hash,
}

pub trait BlobStore: Send + Sync {
    fn put(&self, kind: Kind, bytes: &[u8]) -> Result<Blob>;
    fn get(&self, blob: Blob) -> Result<Option<Vec<u8>>>;
}

pub fn hex(hash: Hash) -> String {
    use std::fmt::Write;
    let mut s = String::with_capacity(64);
    for b in hash {
        let _ = write!(s, "{b:02x}");
    }
    s
}
pub fn parse_hash(s: &str) -> Result<Hash> {
    ensure!(s.len() == 64 && s.is_ascii(), "invalid SHA-256");
    let mut hash = [0; 32];
    for (i, b) in hash.iter_mut().enumerate() {
        *b = u8::from_str_radix(&s[i * 2..i * 2 + 2], 16)?;
    }
    Ok(hash)
}
// A read-only hint avoids writing orphan recordings for every ordinary
// non-PB. Only the serialized write makes the eligibility decision. If a
// concurrent invalidation made omitted media eligible, roll back and stage
// everything once without consulting the hint.
// Keep $1..$10 in binding order on SQLite. As in the personal best
// lookup, narrow by player before comparing map and rules digests.
pub(super) const PREFLIGHT: &str = "WITH board AS NOT MATERIALIZED (
 SELECT 1 FROM records WHERE map=$1 AND map_sha256=$2 AND supplement_sha256=$3 AND rules_sha256=$4
 AND track=$5 AND stage=$6 AND style=$7 AND elapsed_ns<=$8 AND sim_version=$9),
 mine AS MATERIALIZED (
 SELECT map_sha256,supplement_sha256,rules_sha256,sim_version FROM records
 WHERE player=$10 AND map=$1 AND track=$5 AND stage=$6 AND style=$7 AND elapsed_ns<=$8)
 SELECT NOT EXISTS(SELECT 1 FROM mine WHERE map_sha256=$2 AND supplement_sha256=$3
 AND rules_sha256=$4 AND sim_version=$9), NOT EXISTS(SELECT 1 FROM board LIMIT 1 OFFSET 9)";
#[derive(Default)]
pub(super) struct Prepared {
    pub cgh: Option<Hash>,
    pub cin: Option<Hash>,
    pub cin_inline: Option<Vec<u8>>,
    pub revision: Option<Hash>,
    omitted_ghost: bool,
    omitted_input: bool,
}
impl Prepared {
    pub fn stage(
        store: Option<&FileBlobStore>,
        run: Run,
        frames: Option<&[u8]>,
        inputs: Option<&[u8]>,
        retention: Retention,
        hint: impl FnOnce() -> Result<(bool, bool)>,
    ) -> Result<Self> {
        // The record gate (or direct writer) validated the row once,
        // before any publication attempts or restaging.
        let mut data = Self::default();
        let Some(store) = store else { return Ok(data) };
        data.revision = store.pin(run.board.content)?;
        if frames.is_none() && inputs.is_none() {
            return Ok(data);
        }
        let (pb, top) = hint()?;
        if let Some(frames) = frames {
            if pb {
                data.cgh = Some(store.put(Kind::Ghost, frames)?.sha256)
            } else {
                data.omitted_ghost = true
            }
        }
        if let Some(raw) = inputs {
            if pb && (top || retention.require_cin) {
                let proof = pack_inputs(raw)?;
                // Short, lower-ranked PBs share the existing durable commit.
                // Keep top-ten recordings and large objects in the blob store.
                data.cin = Some(if !top && proof.len() <= INLINE_LIMIT {
                    let digest = Sha256::digest(&proof).into();
                    data.cin_inline = Some(proof);
                    digest
                } else {
                    store.put(Kind::Inputs, &proof)?.sha256
                });
            } else {
                data.omitted_input = true
            }
        }
        Ok(data)
    }
    pub fn select(
        mut self,
        pb: bool,
        retention: Retention,
        top: impl FnOnce() -> Result<bool>,
    ) -> Result<Self> {
        if !pb {
            return Ok(Self {
                revision: self.revision,
                ..Self::default()
            });
        }
        if self.omitted_ghost {
            bail!(Restage)
        }
        if retention.require_cin {
            // A concurrent invalidation may promote this run to the top
            // ten. Retry outside the lock to install the individual file.
            if self.omitted_input || self.cin_inline.is_some() && top()? {
                bail!(Restage)
            }
        } else if self.cin.is_some() || self.omitted_input {
            if !top()? {
                self.cin = None;
            } else if self.omitted_input {
                bail!(Restage)
            }
        }
        Ok(self)
    }
}
#[derive(Debug)]
struct Restage;
impl std::fmt::Display for Restage {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("eligibility changed during staging")
    }
}
impl std::error::Error for Restage {}
pub(super) fn staged<T>(mut f: impl FnMut(bool) -> Result<T>) -> Result<T> {
    match f(false) {
        Err(e) if e.is::<Restage>() => f(true),
        other => other,
    }
}

#[cfg(feature = "test-support")]
#[derive(Default)]
pub struct Probe {
    pub delay_ms: AtomicU64,
    pub delayed: AtomicU64,
    pub lose_next_ack: std::sync::atomic::AtomicBool,
    pub ambiguous_recovered: AtomicU64,
    pub retries: AtomicU64,
    /// Elapsed ns at lock response, last DML and durable COMMIT response.
    /// The last reading bounds the hold from above, including the wait.
    pub locks: std::sync::Mutex<Vec<(u64, u64, u64)>>,
}
#[derive(Clone)]
pub struct FileBlobStore {
    #[cfg(feature = "test-support")]
    pub probe: Option<std::sync::Arc<Probe>>,
    mounted: HashMap<ContentIdentity, Hash>,
    pub(super) root: PathBuf,
    // Clones share a single OS lease. Immutable pre-v10 snapshots need
    // no writable directory or sidecars and never expose a writer.
    lease: Option<Arc<File>>,
}

pub(super) const ACTIVE: &str = "realm is active; stop all servers before destructive gc";

#[derive(Clone, Copy)]
pub(super) struct Object {
    pub packed: Hash,
    pub canonical: Hash,
    pub content: ContentIdentity,
}

impl Object {
    pub fn verify(bytes: &[u8], packed: Hash, content: ContentIdentity) -> Result<Self> {
        let (level, manifest) = carve_bsp::collision::cooked::decode(bytes)?;
        ensure!(
            manifest.packed_sha256 == packed,
            "packed simulation digest mismatch"
        );
        ensure!(
            level.collision.content == content,
            "simulation content mismatch"
        );
        Ok(Self {
            packed,
            canonical: manifest.sha256,
            content,
        })
    }
}

impl FileBlobStore {
    pub(super) fn pin(&self, content: ContentIdentity) -> Result<Option<Hash>> {
        ensure!(
            self.mounted.is_empty() || self.mounted.contains_key(&content),
            "revision differs from run"
        );
        Ok(self.mounted.get(&content).copied())
    }
    pub(super) fn unmount(&mut self, c: ContentIdentity) {
        self.mounted.remove(&c);
    }
    pub(super) fn install(&self, revision: &Revision) -> Result<Object> {
        let bytes = revision.encode()?;
        let packed = self.put(Kind::Simulation, &bytes)?.sha256;
        Object::verify(&bytes, packed, revision.content())
    }
    pub(super) fn mounted(&mut self, object: Object) {
        self.mounted.insert(object.content, object.packed);
    }
    pub(super) fn backfill(&self, content: ContentIdentity, packed: Hash) -> Result<Object> {
        let bytes = self
            .get(Blob {
                kind: Kind::Simulation,
                sha256: packed,
            })?
            .with_context(|| format!("missing v9 simulation object {}", hex(packed)))?;
        Object::verify(&bytes, packed, content)
    }
    #[cfg(feature = "postgres")]
    /// Only promote a v5 board if a hash-checked proof identifies its exact rules.
    pub(super) fn legacy_version(&self, sha256: Hash, rules: Hash) -> Option<SimVersion> {
        let data = self
            .get(Blob {
                kind: Kind::Inputs,
                sha256,
            })
            .ok()??;
        let raw = unpack_inputs(&data).ok()?;
        let end = 7 + VFY1_PHYSICS_WIDTH;
        if !raw.starts_with(b"VFY1\x01\0") || raw.get(end + 96..end + 128)? != rules {
            return None;
        }
        let p = raw.get(7..end)?;
        if p[0] == 1 {
            return Some(SimVersion::IntelFixture);
        }
        Some(carve_sim::Physics::from_v1_v2_bytes(p)?.sim_version())
    }
    pub fn new(path: impl Into<PathBuf>) -> Result<Self> {
        let root = path.into();
        fs::create_dir_all(&root)?;
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(root.join(".carve-realm.lock"))?;
        file.try_lock_shared()
            .context("realm is under exclusive maintenance")?;
        Ok(Self::from_root(root, Some(Arc::new(file))))
    }
    fn from_root(root: PathBuf, lease: Option<Arc<File>>) -> Self {
        Self {
            root,
            lease,
            #[cfg(feature = "test-support")]
            probe: None,
            mounted: HashMap::new(),
        }
    }
    pub(super) fn db_root(path: &Path) -> PathBuf {
        let mut root = path.as_os_str().to_os_string();
        root.push(".blobs");
        root.into()
    }
    pub fn for_db(path: &Path) -> Result<Self> {
        Self::new(Self::db_root(path))
    }
    pub(super) fn snapshot(root: PathBuf) -> Result<Self> {
        let lease = match File::open(root.join(".carve-realm.lock")) {
            Ok(f) => {
                f.try_lock_shared()
                    .context("realm is under exclusive maintenance")?;
                Some(Arc::new(f))
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            Err(e) => return Err(e.into()),
        };
        Ok(Self::from_root(root, lease))
    }
    /// Release only this handle's lease. Never convert a shared OS lock
    /// in place while another publisher (including a clone) can use it.
    pub(super) fn with_gc<T>(
        &mut self,
        delete: bool,
        scan: impl FnOnce(&Self) -> Result<T>,
    ) -> Result<T> {
        if !delete {
            return scan(self);
        }
        let lease = self.lease.as_mut().context("no realm lease")?;
        let file = Arc::get_mut(lease).context(ACTIVE)?;
        file.unlock()?;
        let result = match file.try_lock() {
            Ok(()) => {
                let result = scan(self);
                self.lease.as_ref().context("lost lease")?.unlock()?;
                result
            }
            Err(std::fs::TryLockError::WouldBlock) => Err(anyhow::anyhow!(ACTIVE)),
            Err(std::fs::TryLockError::Error(e)) => Err(e.into()),
        };
        // A competing sweep might acquire exclusivity during the transition.
        // Leave this handle read-only if its shared lease cannot be restored.
        let lease = self.lease.take().context("lost lease")?;
        lease.try_lock_shared().context(ACTIVE)?;
        self.lease = Some(lease);
        result
    }
    pub fn path(&self, blob: Blob) -> PathBuf {
        let hex = hex(blob.sha256);
        self.root
            .join(&hex[..2])
            .join(format!("{hex}.{}", blob.kind.ext()))
    }
    // A donor must have already passed get() and (for revisions) decode.
    pub(super) fn repair(&self, blob: Blob, bytes: &[u8]) -> Result<()> {
        ensure!(self.lease.is_some(), "read-only blob store");
        ensure!(
            (1..=blob.kind.limit()).contains(&bytes.len())
                && Hash::from(Sha256::digest(bytes)) == blob.sha256,
            "invalid repair object"
        );
        self.write_object(blob, bytes)
    }

    fn write_object(&self, blob: Blob, bytes: &[u8]) -> Result<()> {
        static UNIQUE: AtomicU64 = AtomicU64::new(0);
        let target = self.path(blob);
        let dir = target.parent().context("missing blob shard")?;
        fs::create_dir_all(dir)?;
        ensure!(
            dir.symlink_metadata()?.is_dir(),
            "expected a real blob shard"
        );
        if let Some(parent) = self.root.parent() {
            sync_dir(parent)?;
        }
        sync_dir(&self.root)?;
        let (tmp, mut file) = loop {
            let tmp = dir.join(format!(
                ".{}-{}.tmp",
                std::process::id(),
                UNIQUE.fetch_add(1, Ordering::Relaxed)
            ));
            match OpenOptions::new().create_new(true).write(true).open(&tmp) {
                Ok(f) => break (tmp, f),
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(e.into()),
            }
        };
        let result = (|| -> Result<()> {
            file.write_all(bytes)?;
            file.sync_all()?;
            drop(file);
            if let Err(e) = fs::rename(&tmp, &target) {
                // Another server may have installed the identical object.
                if self.get(blob)?.is_none() {
                    return Err(e.into());
                }
                fs::remove_file(&tmp)?;
            }
            sync_dir(dir)
        })();
        if result.is_err() {
            let _ = fs::remove_file(&tmp);
        }
        result
    }
    /// Offline maintenance only. Never follow symlinks or remove foreign
    /// files, malformed names, temporary uploads or a different shard.
    pub(super) fn sweep(&self, keep: &HashSet<Blob>, delete: bool) -> Result<(usize, u64)> {
        let mut count = 0;
        let mut bytes = 0;
        if !self.root.try_exists()? {
            return Ok((0, 0));
        }
        for shard in fs::read_dir(&self.root)? {
            let shard = shard?;
            if !shard.file_type()?.is_dir() {
                continue;
            }
            for entry in fs::read_dir(shard.path())? {
                let entry = entry?;
                if !entry.file_type()?.is_file() {
                    continue;
                }
                let path = entry.path();
                let kind = match path.extension().and_then(|s| s.to_str()) {
                    Some("cgh") => Kind::Ghost,
                    Some("cin") => Kind::Inputs,
                    Some("cvmap-sim") => Kind::Simulation,
                    _ => continue,
                };
                let Some(sha256) = path
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .and_then(|v| parse_hash(v).ok())
                else {
                    continue;
                };
                let blob = Blob { kind, sha256 };
                if self.path(blob) != path || keep.contains(&blob) {
                    continue;
                }
                count += 1;
                bytes += entry.metadata()?.len();
                if delete {
                    fs::remove_file(path)?;
                }
            }
        }
        Ok((count, bytes))
    }
}
#[cfg(unix)]
pub(super) fn sync_dir(p: &Path) -> Result<()> {
    File::open(if p.as_os_str().is_empty() {
        Path::new(".")
    } else {
        p
    })?
    .sync_all()?;
    Ok(())
}
#[cfg(not(unix))]
pub(super) fn sync_dir(_: &Path) -> Result<()> {
    Ok(())
}
impl BlobStore for FileBlobStore {
    fn put(&self, kind: Kind, bytes: &[u8]) -> Result<Blob> {
        ensure!(self.lease.is_some(), "read-only blob store");
        #[cfg(feature = "test-support")]
        if let Some(probe) = &self.probe {
            let delay = probe.delay_ms.load(Ordering::Acquire);
            if delay > 0 {
                probe.delayed.fetch_add(1, Ordering::Release);
                std::thread::sleep(std::time::Duration::from_millis(delay));
            }
        }
        ensure!(
            !bytes.is_empty() && bytes.len() <= kind.limit(),
            "invalid object length"
        );
        let blob = Blob {
            kind,
            sha256: Sha256::digest(bytes).into(),
        };
        if self.get(blob)?.is_some() {
            return Ok(blob);
        }
        self.write_object(blob, bytes)?;
        Ok(blob)
    }
    fn get(&self, blob: Blob) -> Result<Option<Vec<u8>>> {
        let path = self.path(blob);
        for (entry, dir) in [
            (path.parent().context("missing blob shard")?, true),
            (&path, false),
        ] {
            match entry.symlink_metadata() {
                Ok(m) => ensure!(
                    if dir { m.is_dir() } else { m.is_file() },
                    "unexpected blob path type"
                ),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
                Err(e) => return Err(e.into()),
            }
        }
        let file = match File::open(path) {
            Ok(f) => f,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e.into()),
        };
        let len = usize::try_from(file.metadata()?.len())?;
        ensure!(
            (1..=blob.kind.limit()).contains(&len),
            "invalid blob length"
        );
        let mut out = Vec::with_capacity(len);
        file.take(blob.kind.limit() as u64 + 1)
            .read_to_end(&mut out)?;
        if len != out.len() || Hash::from(Sha256::digest(&out)) != blob.sha256 {
            bail!("blob digest mismatch")
        }
        Ok(Some(out))
    }
}

const INLINE_LIMIT: usize = 4096;

/// The same compressed CIN1 object and digest cover both storage paths.
pub(super) fn retained(
    store: &FileBlobStore,
    sha256: Hash,
    inline: Option<Vec<u8>>,
) -> Result<Vec<u8>> {
    if let Some(bytes) = inline {
        ensure!(
            (9..=INLINE_LIMIT).contains(&bytes.len())
                && Hash::from(Sha256::digest(&bytes)) == sha256,
            "input proof digest mismatch"
        );
        return Ok(bytes);
    }
    store
        .get(Blob {
            kind: Kind::Inputs,
            sha256,
        })?
        .context("missing input blob")
}

pub fn pack_inputs(raw: &[u8]) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    encode_inputs(raw, &mut zstd::bulk::Compressor::new(3)?, &mut out)?;
    Ok(out)
}

/// Compress directly into a reusable allocation. Only move the initialized
/// output when making room for the eight-byte envelope.
pub(super) fn encode_inputs(
    raw: &[u8],
    codec: &mut zstd::bulk::Compressor<'_>,
    out: &mut Vec<u8>,
) -> Result<()> {
    ensure!(!raw.is_empty() && raw.len() <= MAX_REPLAY, "input size");
    out.clear();
    out.reserve(8 + zstd::zstd_safe::compress_bound(raw.len()));
    let n = codec.compress_to_buffer(raw, out)?;
    ensure!(n + 8 <= MAX_REPLAY, "input object too large");
    out.resize(n + 8, 0);
    out.copy_within(..n, 8);
    out[..4].copy_from_slice(b"CIN1");
    out[4..8].copy_from_slice(&(raw.len() as u32).to_le_bytes());
    Ok(())
}

pub fn unpack_inputs(bytes: &[u8]) -> Result<Vec<u8>> {
    ensure!(
        (9..=MAX_REPLAY).contains(&bytes.len()) && bytes.starts_with(b"CIN1"),
        "invalid CIN header"
    );
    let size = u32::from_le_bytes(bytes[4..8].try_into()?) as usize;
    ensure!((1..=MAX_REPLAY).contains(&size), "excessive unpacked size");
    let mut decoder = zstd::bulk::Decompressor::new()?;
    decoder.set_parameter(zstd::zstd_safe::DParameter::WindowLogMax(24))?;
    let out = decoder.decompress(&bytes[8..], size)?;
    ensure!(out.len() == size, "truncated input");
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn vfy1_physics_width_is_frozen() {
        use carve_sim::{Physics, SimRevision};
        assert_eq!(VFY1_PHYSICS_WIDTH, 51);
        assert_eq!(VFY1_PHYSICS_WIDTH, Physics::V1_V2_WIDTH);
        assert_eq!(VFY1_PHYSICS_WIDTH, Physics::WIDTH);
        for revision in [SimRevision::V1, SimRevision::V2] {
            let cfg = Physics {
                revision,
                ..Physics::BHOP
            };
            let bytes = cfg.bytes();
            assert_eq!(bytes.len(), VFY1_PHYSICS_WIDTH);
            assert_eq!(Physics::from_v1_v2_bytes(&bytes), Some(cfg));
            assert!(Physics::from_v1_v2_bytes(&bytes[..50]).is_none());
            let mut extended = bytes.to_vec();
            extended.push(0);
            assert!(Physics::from_v1_v2_bytes(&extended).is_none());
        }
    }

    #[cfg(feature = "postgres")]
    #[test]
    fn vfy1_promotion_reads_only_the_original_rules_offset() -> Result<()> {
        use carve_sim::{Physics, SimRevision};
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/tests")
            .join(format!(
                "vfy1-{}-{}",
                std::process::id(),
                std::time::UNIX_EPOCH.elapsed()?.as_nanos()
            ));
        let store = FileBlobStore::new(&path)?;
        let mut raw = b"VFY1\x01\0\x01".to_vec();
        raw.extend(
            Physics {
                revision: SimRevision::V1,
                ..Physics::BHOP
            }
            .bytes(),
        );
        raw.extend([0x55; 96]); // map, supplement and course
        let rules = [0x33; 32];
        assert_eq!(raw.len(), 154);
        raw.extend(rules);
        let install = |data: &[u8]| -> Result<Hash> {
            Ok(store.put(Kind::Inputs, &pack_inputs(data)?)?.sha256)
        };
        let digest = install(&raw)?;
        assert_eq!(
            store.legacy_version(digest, rules),
            Some(SimVersion::BhopV1)
        );
        assert_eq!(store.legacy_version(digest, [0x55; 32]), None);
        assert_eq!(store.legacy_version(install(&raw[..185])?, rules), None);
        raw.insert(154, 0);
        assert_eq!(store.legacy_version(install(&raw)?, rules), None);
        fs::remove_dir_all(path)?;
        Ok(())
    }

    #[test]
    fn recycled_encoder_matches_fresh_cin1_frames() -> Result<()> {
        let mut codec = zstd::bulk::Compressor::new(3)?;
        let mut out = Vec::new();
        let data: Vec<u8> = (0..400_000u32)
            .map(|x| (x.wrapping_mul(2_654_435_761) >> (x % 18)) as u8)
            .collect();
        encode_inputs(&data, &mut codec, &mut out)?;
        let capacity = out.capacity();
        for n in [8, 3072, 309_228, 90_000, 32, data.len(), 1] {
            let raw = &data[..n];
            let mut reference = b"CIN1".to_vec();
            reference.extend_from_slice(&(n as u32).to_le_bytes());
            reference.extend_from_slice(&zstd::bulk::compress(raw, 3)?);
            encode_inputs(raw, &mut codec, &mut out)?;
            assert_eq!(out.capacity(), capacity);
            assert!(reference == out);
            assert_eq!(unpack_inputs(&out)?, raw);
        }
        Ok(())
    }

    #[test]
    fn concurrent_install_corruption_missing_and_safe_gc() -> Result<()> {
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/tests")
            .join(format!(
                "blobs-{}-{:?}",
                std::process::id(),
                std::thread::current().id()
            ));
        let mut store = FileBlobStore::new(&path)?;
        let data = pack_inputs(b"applied")?;
        let ids = std::thread::scope(|scope| {
            (0..8)
                .map(|_| scope.spawn(|| store.put(Kind::Inputs, &data)))
                .collect::<Vec<_>>()
                .into_iter()
                .map(|t| t.join().map_err(|_| anyhow::anyhow!("publisher failed"))?)
                .collect::<Result<Vec<_>>>()
        })?;
        let id = ids[0];
        assert!(ids.iter().all(|i| *i == id));
        assert_eq!(
            unpack_inputs(&store.get(id)?.context("missing")?)?,
            b"applied"
        );
        assert_eq!(retained(&store, id.sha256, Some(data.clone()))?, data);
        let mut tampered = data.clone();
        tampered[8] ^= 1;
        assert!(retained(&store, id.sha256, Some(tampered)).is_err());
        let other = store.put(Kind::Ghost, b"x")?;
        let keep = HashSet::from([id]);
        assert_eq!(store.sweep(&keep, false)?, (1, 1));
        assert_eq!(store.with_gc(true, |s| s.sweep(&keep, true))?, (1, 1));
        assert_eq!(store.get(other)?, None);
        fs::write(store.path(id), b"broken")?;
        assert!(store.get(id).is_err());
        assert!(store.put(Kind::Inputs, &data).is_err());
        fs::remove_dir_all(path)?;
        Ok(())
    }
}
