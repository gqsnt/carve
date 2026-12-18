//! A decode belongs to one level load, from transfer staging to activation.
use anyhow::Result;
use carve_bsp::collision::{Level, cooked as sim};
use carve_vis::scene::{Scene, cooked as vis};
use std::path::Path;

#[derive(Default, Debug)]
pub(crate) struct Reads {
    pub sim: u32,
    pub vis: u32,
    pub bsp: u32,
    pub cooks: u32,
}
impl Reads {
    pub fn simulation(count: &mut u32, path: &Path) -> Result<(Level, sim::Manifest)> {
        *count += 1;
        sim::open(path)
    }
    pub fn visual(count: &mut u32, path: &Path) -> Result<(Scene, vis::Manifest)> {
        *count += 1;
        vis::open(path)
    }
}
#[derive(Default)]
pub(crate) struct Decoded {
    pub sim: Option<Box<(Level, sim::Manifest)>>,
    pub vis: Option<Box<(Scene, vis::Manifest)>>,
    pub reads: Reads,
}

use crate::options::{Level as Selection, Options};
use anyhow::{Context, ensure};
use carve_assets::{Assets, import_props};
use carve_bsp::{
    Bsp, ReadStats,
    collision::{ContentIdentity, read_hulls},
    lump,
};
use carve_db::blob::hex;
use carve_server::Arena;
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File},
    io::{Read, Write},
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
};
pub(crate) type Loaded = (Scene, Arc<Arena>, Assets);
type Hash = [u8; 32];

/// Validate before publishing either member, including when a server supplies
/// no downloadable files. The wire CRCs alone cannot identify a revision.
pub(crate) fn verify(
    level: &Selection,
    source: sim::Source,
    content: ContentIdentity,
) -> Result<()> {
    if let Some(info) = level.info {
        let expected = level
            .expected
            .context("Missing authenticated content hashes")?;
        if expected != content
            || source.directory != info.identity.directory
            || source.gameplay != info.identity.gameplay
            || source.supplement != info.identity.supplement
        {
            return Err(crate::options::MapIssue::new(info, expected, &level.checked, true).into());
        }
    }
    Ok(())
}

pub(crate) fn references(
    o: &Options,
    assets: &mut Assets,
    scene: &Scene,
    arena: &Arena,
) -> Result<()> {
    if let Some(game) = &o.game {
        #[cfg(feature = "audio")]
        let music = crate::audio::music_paths(&arena.map);
        #[cfg(not(feature = "audio"))]
        let music: Vec<String> = {
            let _ = arena;
            Vec::new()
        };
        assets.mount_references(
            game,
            scene
                .library
                .groups
                .iter()
                .flat_map(|s| s.layers.iter().map(|l| l.path.as_str()))
                .chain(music.iter().map(String::as_str)),
        )?;
    }
    Ok(())
}

// The source key includes the whole BSP (also the embedded archive), the
// optional CVP and the VPK directories, which list CRCs of their split entries.
// Partition by cooker version and options. No network string becomes a path.
fn source_key(o: &Options, level: &Selection, running: &impl Fn() -> bool) -> Result<Hash> {
    let mut sha = Sha256::new();
    sha.update(b"carve/local-pair/2");
    sha.update(o.texture_limit.to_le_bytes());
    sha.update([o.shaded as u8, o.no_game as u8, level.auto_props as u8]);
    let mut input = |path: Option<&Path>| -> Result<()> {
        if let Some(path) = path {
            let mut file = File::open(path).with_context(|| path.display().to_string())?;
            let meta = file.metadata()?;
            ensure!(meta.is_file(), "invalid map source");
            let mut bytes = [0; 64 * 1024];
            let mut part = Sha256::new();
            let mut count = 0;
            loop {
                ensure!(running(), "Loading cancelled");
                let n = file.read(&mut bytes)?;
                if n == 0 {
                    break;
                }
                count += n as u64;
                ensure!(count <= meta.len(), "source changed while hashing");
                part.update(&bytes[..n]);
            }
            ensure!(count == meta.len(), "source shortened while hashing");
            sha.update([1]);
            sha.update(part.finalize());
        } else {
            sha.update([0]);
        }
        Ok(())
    };
    input(Some(&level.path))?;
    input(level.props.as_deref())?;
    for pack in Assets::GAME_PACKS {
        let path = o.game.as_ref().map(|d| d.join(pack));
        input(
            path.as_deref()
                .filter(|p| !o.no_game && (!o.shaded || level.auto_props) && p.is_file()),
        )?;
    }
    Ok(sha.finalize().into())
}

#[derive(serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Stamp {
    source: Hash,
    sim: Hash,
    vis: Hash,
    pak: [u64; 3],
}
struct Pair {
    key: Hash,
    root: PathBuf,
}
impl Pair {
    fn new(base: &Path, key: Hash) -> Self {
        Self {
            key,
            root: base.join("local-v1").join(hex(key)),
        }
    }
    fn file(&self, ext: &str) -> PathBuf {
        self.root.join(format!("level.{ext}"))
    }
    fn checked(&self, ext: &str) -> Result<File> {
        let path = self.file(ext);
        ensure!(
            !self.root.is_symlink() && !path.is_symlink() && path.is_file(),
            "invalid local pair member"
        );
        Ok(File::open(path)?)
    }
    fn bytes(&self, ext: &str, cap: usize, sha: Hash) -> Result<Vec<u8>> {
        let file = self.checked(ext)?;
        let len = file.metadata()?.len();
        ensure!(len <= cap as u64, "oversized cache member");
        let mut data = Vec::with_capacity(len as usize);
        file.take(len + 1).read_to_end(&mut data)?;
        ensure!(
            data.len() as u64 == len && Hash::from(Sha256::digest(&data)) == sha,
            "changed cache member"
        );
        Ok(data)
    }
    fn restore(
        &self,
        o: &Options,
        level: &mut Selection,
        running: &impl Fn() -> bool,
    ) -> Result<Loaded> {
        let mut text = String::new();
        self.checked("toml")?.take(4097).read_to_string(&mut text)?;
        ensure!(text.len() <= 4096, "oversized cache stamp");
        let stamp: Stamp = toml::from_str(&text)?;
        ensure!(stamp.source == self.key, "stale local pair");
        level.decoded.reads.sim += 1;
        let (data, m) = sim::decode(&self.bytes("cvmap-sim", sim::MAX_FILE, stamp.sim)?)?;
        ensure!(
            m.provenance == sim::Provenance::LocalCache,
            "unexpected cache provenance"
        );
        ensure!(running(), "Loading cancelled");
        level.decoded.reads.vis += 1;
        let (scene, v) = vis::decode(&self.bytes("cvmap-vis", vis::MAX_FILE, stamp.vis)?)?;
        ensure!(
            v.identity.provenance == vis::Provenance::LocalCache
                && v.identity.content == data.collision.content
                && v.identity.source == m.source,
            "mixed local pair"
        );
        let arena = Arena::from_level(
            &level.path,
            data,
            m.source,
            ReadStats {
                bytes: m.stored as u64,
                gameplay_crc: m.source.gameplay,
                ..Default::default()
            },
        )?;
        let mut assets = Assets::default();
        if !o.no_game && !o.shaded {
            mount(&mut assets, &level.path, stamp.pak)?;
            references(o, &mut assets, &scene, &arena)?;
        }
        Ok((scene, arena, assets))
    }
    fn publish(&self, ext: &str, data: &[u8]) -> Result<Hash> {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        let path = self.file(ext);
        let tmp = self.root.join(format!(
            ".{}-{}-{}.part",
            std::process::id(),
            std::time::UNIX_EPOCH.elapsed()?.as_nanos(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let mut output = File::create_new(&tmp)?;
        let result = (|| -> Result<()> {
            output.write_all(data)?;
            output.sync_all()?;
            drop(output);
            fs::rename(&tmp, path)?;
            Ok(())
        })();
        if result.is_err() {
            let _ = fs::remove_file(tmp);
        }
        result?;
        Ok(Sha256::digest(data).into())
    }
    fn save(
        &self,
        data: &Level,
        scene: &Scene,
        source: sim::Source,
        pak: [u64; 3],
        running: &impl Fn() -> bool,
    ) -> Result<()> {
        let parent = self
            .root
            .parent()
            .context("missing local cache directory")?;
        ensure!(
            !parent.is_symlink() && !self.root.is_symlink(),
            "linked local cache"
        );
        fs::create_dir_all(&self.root)?;
        let id = vis::Identity {
            source,
            content: data.collision.content,
            provenance: vis::Provenance::LocalCache,
        };
        let sim = self.publish(
            "cvmap-sim",
            &sim::cook(data, source, sim::Provenance::LocalCache)?,
        )?;
        ensure!(running(), "Loading cancelled");
        let vis = self.publish("cvmap-vis", &vis::encode(scene, &id)?)?;
        // Commit last. A cancelled write or mismatched generation cannot
        // activate a half-pair even if this process stops between renames.
        ensure!(running(), "Loading cancelled");
        let stamp = Stamp {
            source: self.key,
            sim,
            vis,
            pak,
        };
        self.publish("toml", toml::to_string(&stamp)?.as_bytes())?;
        Ok(())
    }
}
fn mount(assets: &mut Assets, path: &Path, [base, end, missing]: [u64; 3]) -> Result<()> {
    if end > 0 {
        assets.mount_pak(path, base..end, missing)?;
    }
    Ok(())
}

pub(crate) fn raw(
    o: &Options,
    level: &mut Selection,
    running: &impl Fn() -> bool,
) -> Result<Loaded> {
    let pair = o
        .cache
        .as_deref()
        .map(|dir| source_key(o, level, running).map(|key| Pair::new(dir, key)))
        .transpose()?;
    if let Some(pair) = &pair
        && pair.file("toml").is_file()
    {
        match pair.restore(o, level, running) {
            Ok((scene, arena, assets)) => {
                let id = arena.identity;
                verify(
                    level,
                    sim::Source {
                        directory: id.directory,
                        gameplay: id.gameplay,
                        supplement: id.supplement,
                    },
                    arena.map.collision.content,
                )?;
                return Ok((scene, arena, assets));
            }
            Err(e) => eprintln!("Ignoring stale local map cache  {e:#}"),
        }
    }
    ensure!(running(), "Loading cancelled");
    level.decoded.reads.bsp += 1;
    let mut bsp = Bsp::open(&level.path)?;
    let mut assets = Assets::default();
    let textured = !o.shaded && !o.no_game;
    let mut pak = [0; 3];
    if textured || level.auto_props {
        let span = bsp.header().pak_prefix()?;
        if !span.is_empty() {
            pak = [
                span.start,
                span.end,
                bsp.header().lumps[lump::PAK].range().end - span.end,
            ];
            if let Err(e) = mount(&mut assets, &level.path, pak) {
                eprintln!("embedded archive unavailable  {e:#}");
                pak = [0; 3];
            }
        }
        if let Some(game) = &o.game {
            assets.mount_game(game)?;
        }
    }
    let hulls = if let Some(file) = &level.props {
        read_hulls(bsp.header(), File::open(file)?)?
    } else if level.auto_props {
        let (hulls, stats) = import_props(&mut assets, &bsp.static_props()?)?;
        println!(
            "model collision  {}/{} solid props  {} missing  {} invalid  {} hulls",
            stats.included, stats.solid, stats.missing, stats.invalid, stats.hulls
        );
        hulls
    } else {
        vec![]
    };
    let supplement = sim::fingerprint(&hulls);
    let data = bsp.level_with_props(hulls)?;
    let reads = bsp.stats();
    let source = sim::Source {
        directory: bsp.header().directory_id(),
        gameplay: reads.gameplay_crc,
        supplement,
    };
    verify(level, source, data.collision.content)?;
    ensure!(running(), "Loading cancelled");
    let mut scene = Scene::load(&mut bsp, textured.then_some(&mut assets), o.texture_limit)?;
    scene.complete_props(&data.collision)?;
    if let Some(pair) = pair {
        ensure!(running(), "Loading cancelled");
        match pair.save(&data, &scene, source, pak, running) {
            Ok(()) => level.decoded.reads.cooks += 1,
            Err(e) => eprintln!("Local pair not cached  {e:#}"),
        }
        ensure!(running(), "Loading cancelled");
    }
    Ok((
        scene,
        Arena::from_level(&level.path, data, source, reads)?,
        assets,
    ))
}
