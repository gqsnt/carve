//! Offline visual cooker. No display, GPU or installed game is required.
use anyhow::{Context, Result, bail, ensure};
use carve_assets::{Assets, import_props};
use carve_bsp::{
    Bsp,
    collision::{
        cooked::{Source, fingerprint},
        read_hulls,
    },
};
use carve_vis::scene::{
    Scene,
    cooked::{self, Identity, Provenance},
};
use std::{ffi::OsString, fs::File, io::Write, path::PathBuf};

struct Inputs {
    path: PathBuf,
    props: Option<PathBuf>,
    game: Option<PathBuf>,
    no_game: bool,
    provenance: Provenance,
    limit: u32,
}

impl Inputs {
    fn build(&self) -> Result<Vec<u8>> {
        let mut assets = Assets::default();
        if !self.no_game {
            assets.mount_bsp(&self.path)?;
            if let Some(game) = &self.game {
                assets.mount_game(game)?;
            }
        }
        let mut bsp = Bsp::open(&self.path)?;
        let hulls = if let Some(source) = &self.props {
            read_hulls(bsp.header(), File::open(source)?)?
        } else if self.no_game {
            vec![]
        } else {
            import_props(&mut assets, &bsp.static_props()?)?.0
        };
        let supplement = fingerprint(&hulls);
        let level = bsp.level_with_props(hulls)?;
        let source = Source {
            directory: bsp.header().directory_id(),
            gameplay: bsp.stats().gameplay_crc,
            supplement,
        };
        let identity = Identity {
            source,
            content: level.collision.content,
            provenance: self.provenance.clone(),
        };
        let mut scene = Scene::load(&mut bsp, (!self.no_game).then_some(&mut assets), self.limit)?;
        scene.complete_props(&level.collision)?;
        cooked::encode(&scene, &identity)
    }
}

pub fn cook(mut args: impl Iterator<Item = OsString>) -> Result<()> {
    let path=PathBuf::from(args.next().context("cook-vis <map.bsp> <new.cvmap-vis> [--props file.cvp] [--game root|--no-game] [--texture-limit N] [--check-repeat] [--original-cc0 RIGHTS|--cleared-community RIGHTS]")?);
    let output = PathBuf::from(args.next().context("missing output")?);
    ensure!(
        path.extension()
            .is_some_and(|p| p.eq_ignore_ascii_case("bsp"))
            && output.extension().is_some_and(|p| p == "cvmap-vis")
            && !output.try_exists()?,
        "require BSP and new .cvmap-vis destination"
    );
    let mut inputs = Inputs {
        path,
        props: None,
        game: None,
        no_game: false,
        provenance: Provenance::LocalCache,
        limit: 1024,
    };
    let mut repeat = false;
    while let Some(key) = args.next() {
        let mut next = || args.next().context("missing option value");
        match key.to_str() {
            Some("--check-repeat") => repeat = true,
            Some("--props") => inputs.props = Some(next()?.into()),
            Some("--game") => inputs.game = Some(next()?.into()),
            Some("--no-game") => inputs.no_game = true,
            Some("--texture-limit") => {
                inputs.limit = next()?.to_str().context("bad texture limit")?.parse()?
            }
            Some("--original-cc0" | "--cleared-community") => {
                ensure!(
                    inputs.provenance == Provenance::LocalCache,
                    "multiple rights claims"
                );
                let statement = next()?
                    .into_string()
                    .map_err(|_| anyhow::anyhow!("rights must be UTF-8"))?;
                inputs.provenance = if key == "--original-cc0" {
                    Provenance::OriginalCc0(statement)
                } else {
                    Provenance::ClearedCommunity(statement)
                };
            }
            _ => bail!("unknown cook-vis option"),
        }
    }
    ensure!(
        (64..=4096).contains(&inputs.limit) && !(inputs.no_game && inputs.game.is_some()),
        "invalid visual options"
    );
    ensure!(
        inputs.provenance == Provenance::LocalCache
            || (inputs.game.is_none() && inputs.props.is_none()),
        "installed models and external collision supplements require local-cache provenance"
    );
    let bytes = inputs.build()?;
    if repeat {
        ensure!(bytes == inputs.build()?, "non-reproducible visual cook");
    }
    let (scene, info) = cooked::decode(&bytes)?;
    ensure!(
        bytes == cooked::encode(&scene, &info.identity)?,
        "lossy visual round trip"
    );
    let mut f = File::create_new(&output)?;
    f.write_all(&bytes)?;
    f.sync_all()?;
    println!(
        "CVMAPVIS v{}  {:?}  sha256={}  stored={} decoded={} vertices={} indices={} materials={} textures={} atlas={}x{} faces={} displacements={} props={} proxies={} clusters={} hdr={} sky_faces={} fog={} sky_fog={} moving={} water={} roundtrip=exact repeat={repeat}",
        cooked::VERSION,
        info.identity.provenance,
        carve_db::blob::hex(info.sha256),
        info.stored,
        info.decoded,
        scene.vertices.len(),
        scene.plan.capacity(),
        scene.library.entries.len(),
        scene.library.stats.textures,
        scene.atlas.width,
        scene.atlas.height,
        scene.counts.faces,
        scene.counts.displacements,
        scene.counts.props,
        scene.counts.proxies,
        scene.plan.visibility.clusters(),
        scene.counts.hdr,
        scene.counts.sky_faces,
        scene.sky.world_fog.density,
        scene.sky.fog.density,
        scene.moving.len(),
        scene
            .library
            .references
            .iter()
            .filter(|s| s.semantic == carve_vis::scene::Semantic::Water)
            .count()
    );
    Ok(())
}
