//! Explicit little-endian CVMAPSIM v1. Only simulation data enters this
//! container. No Rust layout, pointers, driver data or executable payloads.
use super::tree::Node;
use super::*;
use crate::{Entities, Mat3, Model};
use anyhow::{Context, Result, bail, ensure};
use sha2::{Digest, Sha256};
use std::io::Read;

pub fn fingerprint(hulls: &[Hull]) -> u32 {
    if hulls.is_empty() {
        return 0;
    }
    let mut hash = crc32fast::Hasher::new();
    for h in hulls {
        hash.update(&(h.planes.len() as u32).to_le_bytes());
        for v in h
            .bounds
            .min
            .to_array()
            .into_iter()
            .chain(h.bounds.max.to_array())
        {
            hash.update(&v.to_le_bytes());
        }
        for p in &h.planes {
            for v in p.normal.to_array().into_iter().chain([p.distance]) {
                hash.update(&v.to_le_bytes());
            }
        }
    }
    hash.finalize().max(1)
}

const MAGIC: &[u8; 8] = b"CVMAPSIM";
const VERSION: u16 = 1;
const N: usize = 5;
const BASE: usize = 48 + N * 20;
const MAX_DECODED: usize = 192 * 1024 * 1024;
/// Shared UTF-8 byte limit in the two cookers, both readers and CRV15.
pub const MAX_RIGHTS: usize = 192;
pub const MAX_FILE: usize = 128 * 1024 * 1024;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Provenance {
    LocalCache,
    /// Explicit, operator-supplied rights statement for the source map.
    /// Valve-derived model hulls never get an implicit distribution grant.
    Distributable(String),
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Source {
    pub directory: u32,
    pub gameplay: u32,
    pub supplement: u32,
}
#[derive(Debug)]
pub struct Manifest {
    /// Digest of the decoded, ordered sections, independent of zstd packing.
    pub sha256: [u8; 32],
    /// The original container. This can change across identical recooks.
    pub packed_sha256: [u8; 32],
    pub source: Source,
    pub provenance: Provenance,
    pub decoded: usize,
    pub stored: usize,
}

fn policy(provenance: &Provenance, props: usize) -> Result<&str> {
    match provenance {
        Provenance::LocalCache => Ok(""),
        Provenance::Distributable(rights) => {
            ensure!(
                props == 0,
                "a prop supplement requires local-cache provenance"
            );
            ensure!(
                !rights.trim().is_empty()
                    && rights.len() <= MAX_RIGHTS
                    && !rights.chars().any(char::is_control),
                "supply map redistribution provenance"
            );
            Ok(rights.as_str())
        }
    }
}

struct Write(Vec<u8>);
impl Write {
    fn with_capacity(size: usize) -> Self {
        Self(Vec::with_capacity(size))
    }
    fn u16(&mut self, v: u16) {
        self.0.extend_from_slice(&v.to_le_bytes());
    }
    fn u32(&mut self, v: u32) {
        self.0.extend_from_slice(&v.to_le_bytes());
    }
    fn vec3(&mut self, v: Vec3) {
        for f in v.to_array() {
            self.u32(f.to_bits());
        }
    }
    fn bounds(&mut self, b: Bounds) {
        self.vec3(b.min);
        self.vec3(b.max);
    }
}
struct Reader<'a>(&'a [u8]);
impl<'a> Reader<'a> {
    fn bytes(&mut self, n: usize) -> Result<&'a [u8]> {
        let (part, tail) = self
            .0
            .split_at_checked(n)
            .context("truncated simulation section")?;
        self.0 = tail;
        Ok(part)
    }
    fn array<const K: usize>(&mut self) -> Result<[u8; K]> {
        Ok(self.bytes(K)?.try_into()?)
    }
    fn u16(&mut self) -> Result<u16> {
        Ok(u16::from_le_bytes(self.array()?))
    }
    fn u32(&mut self) -> Result<u32> {
        Ok(u32::from_le_bytes(self.array()?))
    }
    fn count(&mut self, limit: usize) -> Result<usize> {
        let n = self.u32()? as usize;
        ensure!(n <= limit, "count exceeds budget");
        Ok(n)
    }
    fn f(&mut self) -> Result<f32> {
        let v = f32::from_bits(self.u32()?);
        ensure!(v.abs() < 1e8, "invalid simulation scalar");
        Ok(v)
    }
    fn vec3(&mut self) -> Result<Vec3> {
        Ok(Vec3::new(self.f()?, self.f()?, self.f()?))
    }
    fn bounds(&mut self) -> Result<Bounds> {
        let b = Bounds::new(self.vec3()?, self.vec3()?);
        ensure!(b.valid(), "invalid bounds");
        Ok(b)
    }
    fn done(self) -> Result<()> {
        ensure!(self.0.is_empty(), "trailing simulation bytes");
        Ok(())
    }
}

struct Section {
    count: usize,
    data: Vec<u8>,
}
impl Section {
    fn new(count: usize, w: Write) -> Self {
        Self { count, data: w.0 }
    }
}
fn sections(level: &Level, source: Source, provenance: &Provenance) -> Result<[Section; N]> {
    let c = &level.collision;
    let s = c.stats;
    ensure!(c.rule == ContactRule::Crossing, "unsupported brush rule");
    let rights = policy(provenance, s.prop_hulls)?;
    let mut meta = Write::with_capacity(192);
    for v in [source.directory, source.gameplay, source.supplement] {
        meta.u32(v);
    }
    meta.0.extend_from_slice(&c.content.map_sha256);
    meta.0.extend_from_slice(&c.content.supplement_sha256);
    for n in [
        s.disk_brushes,
        s.unreferenced,
        s.unowned_models,
        s.non_axial,
        s.solid_brushes,
        s.prop_hulls,
        s.trigger_brushes,
        s.grids,
        s.hull_triangles,
        s.excluded_triangles,
    ] {
        meta.u32(u32::try_from(n)?);
    }
    meta.u32(c.first_prop);
    meta.u16(u16::from(!rights.is_empty()));
    meta.u16(rights.len() as u16);
    meta.0.extend_from_slice(rights.as_bytes());
    meta.u32(c.initially_off.len() as u32);
    for &id in &c.initially_off {
        meta.u32(id);
    }
    let mut models = Write::with_capacity(level.models.len() * 28);
    // Only model ownership and world-space bounds survive cooking.
    for model in &level.models {
        models.bounds(model.bounds);
        models.u32(model.entity.unwrap_or(u32::MAX));
    }
    let mut geometry = Write::with_capacity(c.planes.len() * 16 + c.grid.len() * 12 + 4);
    geometry.u32(c.grid.len() as u32);
    for p in &c.planes {
        geometry.vec3(p.normal);
        geometry.u32(p.distance.to_bits());
    }
    for &v in &c.grid {
        geometry.vec3(v)
    }
    let mut tree = Write::with_capacity(4 + 40 * (c.tree.nodes.len() + c.tree.items.len()));
    tree.u32(c.tree.nodes.len() as u32);
    for n in &c.tree.nodes {
        tree.bounds(n.bounds);
        tree.u32(n.contents);
        tree.u32(n.escape);
        tree.u32(n.first);
        tree.u32(n.count);
    }
    for i in &c.tree.items {
        tree.bounds(i.bounds);
        tree.u32(i.contents);
        tree.u32(i.entity);
        tree.u32(i.start);
        tree.u16(i.sides);
        tree.u16(i.stride);
    }
    Ok([
        Section::new(1, meta),
        Section {
            count: level.entities.len(),
            data: level.entities.bytes().to_vec(),
        },
        Section::new(level.models.len(), models),
        Section::new(c.planes.len(), geometry),
        Section::new(c.tree.items.len(), tree),
    ])
}

fn prefix(sections: &[Section]) -> Sha256 {
    let mut h = Sha256::new();
    h.update(MAGIC);
    h.update(VERSION.to_le_bytes());
    h.update(0u16.to_le_bytes());
    feed(&mut h, 0, sections.iter());
    h
}
fn feed<'a>(h: &mut Sha256, first: usize, sections: impl Iterator<Item = &'a Section>) {
    for (i, s) in sections.enumerate() {
        let i = first + i;
        h.update((i as u32).to_le_bytes());
        h.update((s.count as u32).to_le_bytes());
        h.update((s.data.len() as u32).to_le_bytes());
        h.update(&s.data);
    }
}
fn canonical(sections: &[Section; N]) -> [u8; 32] {
    prefix(sections).finalize().into()
}
fn pack(sections: &[Section; N], compression: i32) -> Result<Vec<u8>> {
    let total: usize = sections.iter().map(|s| s.data.len()).sum();
    ensure!(total <= MAX_DECODED, "excessive simulation data");
    let mut output = Write::with_capacity(BASE);
    output.0.extend_from_slice(MAGIC);
    output.u16(VERSION);
    output.u16(0);
    output.u32(N as u32);
    output.0.extend_from_slice(&canonical(sections));
    let mut body = Vec::new();
    let mut compressor = zstd::bulk::Compressor::new(compression)?;
    for (i, s) in sections.iter().enumerate() {
        let compressed = compressor.compress(&s.data)?;
        output.u32(i as u32);
        output.u32((BASE + body.len()) as u32);
        output.u32(compressed.len() as u32);
        output.u32(s.data.len() as u32);
        output.u32(s.count as u32);
        body.extend_from_slice(&compressed);
    }
    ensure!(
        output.0.len() + body.len() <= MAX_FILE,
        "oversized packed simulation"
    );
    output.0.extend_from_slice(&body);
    Ok(output.0)
}

pub fn cook(level: &Level, source: Source, provenance: Provenance) -> Result<Vec<u8>> {
    cook_with_level(level, source, provenance, 3)
}

/// The compression level affects only the packed object, never its section digest.
pub fn cook_with_level(
    level: &Level,
    source: Source,
    provenance: Provenance,
    compression: i32,
) -> Result<Vec<u8>> {
    ensure!(
        (1..=19).contains(&compression),
        "invalid simulation compression level"
    );
    pack(&sections(level, source, &provenance)?, compression)
}

/// Verify the entire object before trusting the canonical digest in its header.
pub fn canonical_sha256(bytes: &[u8]) -> Result<[u8; 32]> {
    Ok(decode(bytes)?.1.sha256)
}

struct Frame<'a> {
    bytes: &'a [u8],
    decoded: usize,
    count: usize,
}
impl Frame<'_> {
    fn expand(&self) -> Result<Section> {
        let mut decoder = zstd::bulk::Decompressor::new()?;
        decoder.set_parameter(zstd::zstd_safe::DParameter::WindowLogMax(27))?;
        let data = decoder.decompress(self.bytes, self.decoded)?;
        ensure!(data.len() == self.decoded, "wrong decoded size");
        Ok(Section {
            data,
            count: self.count,
        })
    }
}
fn unpack(bytes: &[u8]) -> Result<[Frame<'_>; N]> {
    ensure!(
        (BASE..=MAX_FILE).contains(&bytes.len()),
        "invalid file size"
    );
    let mut r = Reader(bytes);
    ensure!(
        r.bytes(8)? == MAGIC && r.u16()? == VERSION && r.u16()? == 0 && r.u32()? as usize == N,
        "incompatible simulation version"
    );
    r.bytes(32)?;
    let mut next = BASE;
    let mut total = 0;
    let mut result = Vec::with_capacity(N);
    for (i, (max_len, max_count)) in [
        (270000, 1),
        (16 << 20, 65536),
        (16384 * 28, 16384),
        (128 << 20, 2_000_000),
        (80 << 20, 1_000_000),
    ]
    .into_iter()
    .enumerate()
    {
        ensure!(
            r.u32()? as usize == i && r.u32()? as usize == next,
            "unordered or overlapping sections"
        );
        let packed = r.count(MAX_FILE)?;
        let decoded = r.count(max_len)?;
        let count = r.count(max_count)?;
        total += decoded;
        ensure!(
            total <= MAX_DECODED && next + packed <= bytes.len() && packed > 0,
            "invalid section sizes"
        );
        let frame = &bytes[next..next + packed];
        ensure!(
            zstd::zstd_safe::find_frame_compressed_size(frame) == Ok(packed),
            "not one zstd frame"
        );
        result.push(Frame {
            count,
            bytes: frame,
            decoded,
        });
        next += packed;
    }
    ensure!(next == bytes.len(), "unexpected bytes after sections");
    let result: [Frame<'_>; N] = result
        .try_into()
        .map_err(|_| anyhow::anyhow!("section count"))?;
    Ok(result)
}

fn open_file(path: &std::path::Path) -> Result<(std::io::Take<std::fs::File>, usize)> {
    let file = std::fs::File::open(path)?;
    let n = usize::try_from(file.metadata()?.len())?;
    ensure!((BASE..=MAX_FILE).contains(&n), "invalid cvmap-sim length");
    Ok((file.take(n as u64 + 1), n))
}
fn read_file(path: &std::path::Path) -> Result<Vec<u8>> {
    let (mut file, n) = open_file(path)?;
    let mut bytes = Vec::with_capacity(n);
    file.read_to_end(&mut bytes)?;
    ensure!(bytes.len() == n, "simulation file changed during load");
    Ok(bytes)
}
pub fn open(path: &std::path::Path) -> Result<(Level, Manifest)> {
    decode(&read_file(path)?)
}

/// A verified file origin avoids keeping a second, compressed copy of
/// every resident arena. A replacement between load and mount fails closed.
#[derive(Debug)]
pub struct Packed {
    path: std::path::PathBuf,
    sha256: [u8; 32],
    source: Source,
}
impl Manifest {
    /// Staging may rename a verified file before mounting it.
    pub fn packed_at(&self, path: &std::path::Path) -> Result<Packed> {
        Ok(Packed {
            path: std::path::absolute(path)?,
            sha256: self.packed_sha256,
            source: self.source,
        })
    }
}
impl Packed {
    pub fn heap_bytes(&self) -> usize {
        self.path.capacity()
    }
    /// Warm loader check. The mount still verifies the actual bytes it uses.
    pub fn is_current(&self) -> bool {
        // The origin can be large. Keep only a streaming digest on a hit.
        open_file(&self.path).is_ok_and(|(mut file, n)| {
            let mut sha = Sha256::new();
            std::io::copy(&mut file, &mut sha).is_ok_and(|read| read == n as u64)
                && <[u8; 32]>::from(sha.finalize()) == self.sha256
        })
    }
    pub fn bytes(&self, source: Source) -> Result<Vec<u8>> {
        ensure!(source == self.source, "different simulation source");
        let bytes = read_file(&self.path)?;
        ensure!(
            <[u8; 32]>::from(Sha256::digest(&bytes)) == self.sha256,
            "mounted simulation file changed"
        );
        Ok(bytes)
    }
}
pub fn decode(bytes: &[u8]) -> Result<(Level, Manifest)> {
    let s = unpack(bytes)?;
    let decoded = s.iter().map(|s| s.decoded).sum::<usize>();
    let sha256: [u8; 32] = bytes[16..48].try_into()?;
    // The compressed geometry dominates large maps. Decode and validate it
    // concurrently with the independent entity text and model references.
    // Hash the original decoded sections in file order before publishing.
    std::thread::scope(|scope| {
        let read_geometry = || geometry(&s[3]);
        let worker = if decoded >= 512 * 1024 {
            Some(std::thread::Builder::new().spawn_scoped(scope, read_geometry)?)
        } else {
            None
        };
        let front = [s[0].expand()?, s[1].expand()?, s[2].expand()?];
        let mut hash = prefix(&front);
        let [meta, objects, models] = front;
        let mut m = Reader(&meta.data);
        ensure!(
            meta.count == 1 && objects.count > 0 && models.count > 0,
            "missing world"
        );
        let source = Source {
            directory: m.u32()?,
            gameplay: m.u32()?,
            supplement: m.u32()?,
        };
        let content = ContentIdentity {
            map_sha256: m.array()?,
            supplement_sha256: m.array()?,
        };
        let stats = CollisionStats {
            disk_brushes: m.count(65536)?,
            unreferenced: m.count(65536)?,
            unowned_models: m.count(16384)?,
            non_axial: m.count(65536)?,
            solid_brushes: m.count(200000)?,
            prop_hulls: m.count(131072)?,
            trigger_brushes: m.count(65536)?,
            grids: m.count(65536)?,
            hull_triangles: m.count(40_000_000)?,
            excluded_triangles: m.count(40_000_000)?,
        };
        let first_prop = m.u32()?;
        let scope = m.u16()?;
        let n = usize::from(m.u16()?);
        ensure!(n <= MAX_RIGHTS, "provenance exceeds byte limit");
        let rights = std::str::from_utf8(m.bytes(n)?)?;
        let provenance = match scope {
            0 if rights.is_empty() => Provenance::LocalCache,
            1 => Provenance::Distributable(rights.into()),
            _ => bail!("unknown provenance"),
        };
        policy(&provenance, stats.prop_hulls)?;
        ensure!(
            (source.supplement == 0) == (stats.prop_hulls == 0),
            "inconsistent supplement provenance"
        );
        let entities = Entities::parse(objects.data)?;
        ensure!(entities.len() == objects.count, "entity count mismatch");
        let count = m.count(entities.len())?;
        let mut initially_off = Vec::with_capacity(count);
        for _ in 0..count {
            let id = m.u32()?;
            ensure!(
                (id as usize) < entities.len()
                    && initially_off.last().is_none_or(|&prev| prev < id),
                "bad switch reference"
            );
            initially_off.push(id);
        }
        m.done()?;
        let models = read_models(models, &entities)?;
        let tree = s[4].expand()?;
        let (geo, planes, grid) = match worker {
            Some(handle) => handle
                .join()
                .map_err(|_| anyhow::anyhow!("geometry worker failed"))??,
            None => read_geometry()?,
        };
        ensure!(first_prop as usize <= planes.len(), "invalid plane range");
        let finish_hash = || {
            feed(&mut hash, 3, [&geo, &tree].into_iter());
            <[u8; 32]>::from(hash.finalize()) == sha256
        };
        let validate = || {
            read_tree(
                &tree,
                entities.len(),
                &grid,
                planes.len(),
                first_prop,
                stats,
            )
        };
        let (valid, tree) = if decoded >= 512 * 1024 {
            std::thread::scope(|scope| -> Result<_> {
                let worker = std::thread::Builder::new().spawn_scoped(scope, finish_hash)?;
                let checked = validate();
                Ok((
                    worker
                        .join()
                        .map_err(|_| anyhow::anyhow!("digest worker failed"))?,
                    checked?,
                ))
            })?
        } else {
            (finish_hash(), validate()?)
        };
        ensure!(valid, "canonical SHA-256 mismatch");
        let collision = Collision {
            rule: ContactRule::Crossing,
            tree,
            initially_off,
            first_prop,
            planes,
            grid,
            content,
            stats,
        };
        Ok((
            Level {
                entities,
                models,
                collision,
            },
            Manifest {
                sha256,
                packed_sha256: Sha256::digest(bytes).into(),
                source,
                provenance,
                decoded,
                stored: bytes.len(),
            },
        ))
    })
}
fn geometry(frame: &Frame<'_>) -> Result<(Section, Vec<Plane>, Vec<Vec3>)> {
    let geometry = frame.expand()?;
    let mut g = Reader(&geometry.data);
    let n = g.count(8_000_000)?;
    ensure!(g.0.len() == 16 * geometry.count + 12 * n, "geometry sizes");
    // Validate the stride once, then decode fixed-size fields directly.
    let (brushes, points) = g.0.split_at(16 * geometry.count);
    let load = |p: &[u8]| {
        Vec3::new(
            f32::from_le_bytes([p[0], p[1], p[2], p[3]]),
            f32::from_le_bytes([p[4], p[5], p[6], p[7]]),
            f32::from_le_bytes([p[8], p[9], p[10], p[11]]),
        )
    };
    let mut planes = Vec::with_capacity(geometry.count);
    for p in brushes.as_chunks::<16>().0 {
        let normal = load(p);
        let distance = f32::from_le_bytes([p[12], p[13], p[14], p[15]]);
        ensure!(
            (0.9..=1.1).contains(&normal.length_squared()) && distance.abs() < 1e8,
            "bad collision plane"
        );
        planes.push(Plane { normal, distance });
    }
    let mut grid = Vec::with_capacity(n);
    for p in points.as_chunks::<12>().0 {
        let v = load(p);
        ensure!(v.abs().cmplt(Vec3::splat(1e8)).all(), "invalid grid point");
        grid.push(v);
    }
    Ok((geometry, planes, grid))
}

fn read_models(section: Section, entities: &Entities) -> Result<Vec<Model>> {
    ensure!(section.data.len() == section.count * 28, "model length");
    let mut input = Reader(&section.data);
    let mut models = Vec::with_capacity(section.count);
    for i in 0..section.count {
        let bounds = input.bounds()?;
        let owner = input.u32()?;
        let entity = (owner != u32::MAX).then_some(owner);
        ensure!(i > 0 || entity == Some(0), "invalid world owner");
        let mut origin = Vec3::ZERO;
        let mut rotation = Mat3::IDENTITY;
        if let Some(id) = entity {
            let e = entities.get(id).context("invalid model owner")?;
            if i > 0 {
                ensure!(e.model() == Some(i), "model ownership mismatch");
                origin = e.origin();
                rotation = crate::rotation(e.angles());
            }
        }
        models.push(Model {
            bounds,
            entity,
            origin,
            rotation,
            head: -1,
            faces: 0..0,
        });
    }
    Ok(models)
}

fn read_tree(
    section: &Section,
    entities: usize,
    grid: &[Vec3],
    planes: usize,
    first_prop: u32,
    stats: CollisionStats,
) -> Result<Tree> {
    let mut r = Reader(&section.data);
    let count = r.count(section.count)?;
    ensure!(r.0.len() == 40 * (section.count + count), "BVH lengths");
    let mut nodes = Vec::with_capacity(count);
    for index in 0..count {
        let n = Node {
            bounds: r.bounds()?,
            contents: r.u32()?,
            escape: r.u32()?,
            first: r.u32()?,
            count: r.u32()?,
        };
        ensure!(
            (index + 1..=count).contains(&(n.escape as usize)),
            "cyclic BVH escape"
        );
        nodes.push(n);
    }
    let mut items = Vec::with_capacity(section.count);
    let mut owned = vec![false; planes];
    let (mut solids, mut triggers, mut props, mut tiles) = (0, 0, 0, 0);
    for _ in 0..section.count {
        let i = Item {
            bounds: r.bounds()?,
            contents: r.u32()?,
            entity: r.u32()?,
            start: r.u32()?,
            sides: r.u16()?,
            stride: r.u16()?,
        };
        ensure!(
            (i.entity as usize) < entities
                && i.contents != 0
                && i.contents & !(TRIGGER | PLAYER_SOLID | LADDER | WATER) == 0,
            "invalid item reference or mask"
        );
        let at = i.start as usize;
        if i.sides == 0 {
            ensure!(
                i.entity == 0 && matches!(i.stride, 5 | 9 | 17) && at < grid.len(),
                "invalid displacement stride"
            );
            let mut extent = Bounds::EMPTY;
            for y in 0..5 {
                let base = at + y * usize::from(i.stride);
                for &v in grid.get(base..base + 5).context("invalid grid reference")? {
                    extent = extent.union(Bounds::point(v));
                }
            }
            ensure!(i.bounds == extent, "wrong tile bounds");
            tiles += 1;
        } else {
            ensure!(
                i.stride == 0 && (4..=4096).contains(&i.sides) && at < planes,
                "invalid brush range"
            );
            let end = at + usize::from(i.sides);
            let range = owned.get_mut(at..end).context("bad plane reference")?;
            ensure!(!range.contains(&true), "overlapping brush ranges");
            range.fill(true);
            if i.start >= first_prop {
                ensure!(i.entity == 0 && i.contents == SOLID, "invalid prop brush");
                props += 1;
            } else {
                ensure!(end <= first_prop as usize, "brush spans prop boundary")
            }
            if i.contents & TRIGGER == 0 {
                solids += 1
            } else {
                triggers += 1
            }
        }
        items.push(i);
    }
    ensure!(
        !owned.contains(&false)
            && (solids, triggers, props, tiles * 32)
                == (
                    stats.solid_brushes,
                    stats.trigger_brushes,
                    stats.prop_hulls,
                    stats.hull_triangles
                ),
        "inconsistent collision totals"
    );
    let tree = Tree { nodes, items };
    let mut cursor = 0;
    if section.count > 0 {
        validate_subtree(&tree, &mut cursor, 0, section.count, 0)?;
    }
    ensure!(cursor == count, "unreachable BVH nodes");
    Ok(tree)
}

// Derive the split from item counts rather than following offsets in
// untrusted data. All exits, leaf ranges, bounds and masks must match.
fn validate_subtree(
    t: &Tree,
    index: &mut usize,
    first: usize,
    len: usize,
    depth: u8,
) -> Result<(Bounds, u32)> {
    ensure!(depth <= 24 && len > 0, "invalid BVH depth");
    let n = t.nodes.get(*index).context("missing BVH child")?;
    *index += 1;
    ensure!(n.first as usize == first, "wrong subtree range");
    let (bounds, mask) = if len <= 6 {
        ensure!(n.count as usize == len, "invalid BVH leaf size");
        let mut b = Bounds::EMPTY;
        let mut mask = 0;
        for i in t
            .items
            .get(first..first + len)
            .context("leaf out of bounds")?
        {
            b = b.union(i.bounds);
            mask |= i.contents;
        }
        (b, mask)
    } else {
        ensure!(n.count == 0, "invalid internal node");
        let mid = len / 2;
        let a = validate_subtree(t, index, first, mid, depth + 1)?;
        let b = validate_subtree(t, index, first + mid, len - mid, depth + 1)?;
        (a.0.union(b.0), a.1 | b.1)
    };
    ensure!(
        n.escape as usize == *index && n.bounds == bounds && n.contents == mask,
        "corrupt BVH summary"
    );
    Ok((bounds, mask))
}

#[cfg(test)]
mod tests {
    use super::*;
    fn level() -> Result<Level> {
        let mut b = CollisionBuilder::default();
        for n in 0..12 {
            b.cuboid(
                Bounds::point(Vec3::splat(n as f32)).expand(Vec3::ONE),
                SOLID,
                0,
            )?;
        }
        Ok(Level {
            collision: b.finish(),
            entities: Entities::parse(br#"{"classname" "worldspawn"}"#.to_vec())?,
            models: vec![Model {
                bounds: Bounds::new(-Vec3::ONE, Vec3::splat(22.)),
                origin: Vec3::ZERO,
                rotation: Mat3::IDENTITY,
                entity: Some(0),
                head: -1,
                faces: 0..0,
            }],
        })
    }
    #[test]
    fn v1_boundaries_digest_and_fuzz() -> Result<()> {
        let level = level()?;
        let source = Source::default();
        let bytes = cook(&level, source, Provenance::LocalCache)?;
        assert_eq!(bytes, cook(&level, source, Provenance::LocalCache)?);
        let (other, manifest) = decode(&bytes)?;
        let recooked = cook_with_level(&level, source, Provenance::LocalCache, 9)?;
        assert_ne!(bytes, recooked);
        assert_eq!(
            manifest.packed_sha256,
            <[u8; 32]>::from(Sha256::digest(&bytes))
        );
        assert_ne!(manifest.packed_sha256, decode(&recooked)?.1.packed_sha256);
        assert_eq!(canonical_sha256(&recooked)?, manifest.sha256);
        let mut damaged = bytes.clone();
        damaged[16] ^= 1;
        assert!(canonical_sha256(&damaged).is_err());
        assert_eq!(other.collision.stats.solid_brushes, 12);
        assert_eq!(manifest.provenance, Provenance::LocalCache);
        for n in 0..bytes.len() {
            assert!(decode(&bytes[..n]).is_err());
        }
        let mut rng = 321876u32;
        for _ in 0..2048 {
            rng = rng.wrapping_mul(1664525).wrapping_add(1013904223);
            let mut sample = bytes.clone();
            sample[rng as usize % bytes.len()] ^= 1 << ((rng >> 20) & 7);
            if let Ok((_, info)) = decode(&sample) {
                assert_eq!(info.sha256, manifest.sha256);
            }
        }
        Ok(())
    }
    #[test]
    fn well_hashed_but_invalid_graph_floats_and_provenance() -> Result<()> {
        let mut l = level()?;
        for (index, at, word) in [
            (2, 0, f32::NAN.to_bits()),
            (3, 4, f32::INFINITY.to_bits()),
            (3, 0, u32::MAX),
            (4, 32, 0),
            (4, 32, 1),
            (4, 36, 55),
            (4, 40, 999),
            (4, 0, u32::MAX),
            (4, 4 + 40 * 3 + 32, u32::MAX),
        ] {
            let mut s = sections(&l, Source::default(), &Provenance::LocalCache)?;
            s[index].data[at..at + 4].copy_from_slice(&word.to_le_bytes());
            assert!(
                decode(&pack(&s, 3)?).is_err(),
                "accepted {index} {at} {word}"
            );
        }
        let limit = Provenance::Distributable("é".repeat(MAX_RIGHTS / 2));
        let at_limit = cook(&l, Source::default(), limit.clone())?;
        assert_eq!(decode(&at_limit)?.1.provenance, limit);
        let too_long = Provenance::Distributable("é".repeat(MAX_RIGHTS / 2) + "x");
        assert!(cook(&l, Source::default(), too_long).is_err());
        let rights = Provenance::Distributable("original test geometry".into());
        let granted = cook(&l, Source::default(), rights.clone())?;
        assert_eq!(decode(&granted)?.1.provenance, rights);
        l.collision.stats.prop_hulls = 1;
        assert!(cook(&l, Source::default(), rights).is_err());
        Ok(())
    }
}
