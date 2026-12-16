use super::*;
use crate::{options::Options, play};
use carve_bsp::{Bsp, collision::cooked, lump::*};
use carve_net::{Remote, auth};
use carve_server::{Arena, Catalog, Dedicated, Server};
use carve_sim::Physics;
use std::{
    net::TcpListener,
    sync::atomic::{AtomicBool, Ordering},
    time::Instant,
};

/// Original one-leaf test arena, with no textures or external assets.
fn floor() -> Vec<u8> {
    let mut dst = vec![0u8; 1036];
    dst[..4].copy_from_slice(b"VBSP");
    dst[4] = 20;
    let mut lump = |id: usize, data: &[u8]| {
        let at = 8 + id * 16;
        let pos = dst.len() as u32;
        dst[at..at + 4].copy_from_slice(&pos.to_le_bytes());
        dst[at + 4..at + 8].copy_from_slice(&(data.len() as u32).to_le_bytes());
        dst.extend(data);
    };
    lump(
        ENTITIES,
        br#"{"classname" "worldspawn"}{"classname" "info_player_terrorist" "origin" "0 0 1"}"#,
    );
    let mut model = vec![0; 48];
    for i in 0..6 {
        let edge = if i < 3 { -256f32 } else { 256. };
        model[i * 4..i * 4 + 4].copy_from_slice(&edge.to_le_bytes());
    }
    model[36..40].copy_from_slice(&(-1i32).to_le_bytes());
    lump(MODELS, &model);
    let mut leaf = [0; 56];
    leaf[26] = 1;
    lump(LEAVES, &leaf);
    lump(LEAF_BRUSHES, &[0, 0]);
    let mut brush = [0; 12];
    brush[4] = 6;
    brush[8] = 1;
    lump(BRUSHES, &brush);
    let mut planes = [0; 120];
    let mut sides = [0; 48];
    for i in 0..6 {
        let at = i * 20 + (i / 2) * 4;
        let sign = if i % 2 == 0 { 1f32 } else { -1. };
        let distance = if i == 4 { 0f32 } else { 256. };
        planes[at..at + 4].copy_from_slice(&sign.to_le_bytes());
        planes[i * 20 + 12..i * 20 + 16].copy_from_slice(&distance.to_le_bytes());
        sides[i * 8] = i as u8;
    }
    lump(PLANES, &planes);
    lump(BRUSH_SIDES, &sides);
    dst
}
fn directory() -> Result<PathBuf> {
    let base = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/tests");
    let path = base.join(format!(
        "dl-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)?
            .as_nanos()
    ));
    fs::create_dir_all(path.join("empty"))?;
    Ok(path)
}

#[test]
fn empty_catalog_uses_verified_http_before_session() -> Result<()> {
    let root = directory()?;
    let raw = floor();
    let path = root.join("surf_test.bsp");
    fs::write(&path, &raw)?;
    let arena = Arena::open(&path, None)?;
    let mut bsp = Bsp::open(&path)?;
    let rights = "original unit test arena";
    let level = bsp.level()?;
    let cooked = cooked::cook(
        &level,
        cooked::Source {
            directory: arena.identity.directory,
            gameplay: arena.identity.gameplay,
            supplement: 0,
        },
        cooked::Provenance::Distributable(rights.into()),
    )?;
    let issuer = auth::Issuer::generate()?;
    issuer
        .mint(103, "example", "test", "dev", "carve", auth::now() + 60)?
        .save(&root.join("test.ticket"))?;
    let mut s = Server::new(
        arena.clone(),
        Physics::SURF,
        Box::new(carve_db::Sqlite::memory()?),
    )?;
    s.auth.issuer = issuer.public_key();
    s.auth.allow_guest = false;
    let web = TcpListener::bind("127.0.0.1:0")?;
    web.set_nonblocking(true)?;
    let http = web.local_addr()?;
    for (format, data) in [(Format::Bsp, &raw), (Format::CvmapSim, &cooked)] {
        s.downloads.push(Download {
            format,
            bytes: data.len() as u64,
            sha256: Sha256::digest(data).into(),
            url: format!("http://{http}/{}", format.extension()),
            rights: rights.into(),
        });
    }
    let mut d = Dedicated::bind(s, "127.0.0.1:0".parse()?)?;
    let addr = d.local_addr()?;
    let cfg = root.join("client.toml");
    fs::write(
        &cfg,
        r#"name="test"
steam_autodiscovery=false
maps_dir="empty"
auth_ticket="test.ticket"
cache="dl"
[video]
shaded=true
[fastdl]
allow_loopback=true
quota_mib=1
"#,
    )?;
    let options = Options::parse(vec![
        "--config".into(),
        cfg.into(),
        "--connect".into(),
        addr.to_string().into(),
    ])?
    .context("no options")?;
    assert!(options.game.is_none());
    assert!(Catalog::scan(&options.maps_dir)?.files().is_empty());
    let done = AtomicBool::new(false);
    std::thread::scope(|scope| -> Result<()> {
        let server = scope.spawn(|| -> Result<()> {
            let start = Instant::now();
            let mut requests = 0;
            while !done.load(Ordering::Acquire) && start.elapsed() < Duration::from_secs(12) {
                d.poll()?;
                if let Ok((mut stream, _)) = web.accept() {
                    stream.set_read_timeout(Some(Duration::from_secs(2)))?;
                    let mut buf = [0; 2048];
                    let n = stream.read(&mut buf)?;
                    let is_bsp = buf[..n].starts_with(b"GET /bsp ");
                    let mut data = if is_bsp { raw.clone() } else { cooked.clone() };
                    if requests == 0 {
                        data[0] ^= 1;
                    }
                    write!(
                        stream,
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        data.len()
                    )?;
                    if requests == 1 {
                        // Rotate after sending the header, before the body is available.
                        let mut replacement = Arena::open(&path, None)?;
                        std::sync::Arc::get_mut(&mut replacement)
                            .context("unique")?
                            .name = "surf_after".into();
                        let mut next = Server::new(
                            replacement,
                            Physics::SURF,
                            Box::new(carve_db::Sqlite::memory()?),
                        )?;
                        next.auth = d.server.auth.clone();
                        next.downloads = d.server.downloads.clone();
                        d.changelevel(next)?;
                    }
                    stream.write_all(&data)?;
                    requests += 1;
                }
                std::thread::yield_now();
            }
            d.poll()?;
            assert_eq!(requests, 5);
            assert_eq!(d.traffic().joined, 1);
            Ok(())
        });
        let result = (|| -> Result<()> {
            let err = options
                .resolve_level(|| true)
                .err()
                .context("accepted corruption")?;
            ensure!(
                err.to_string().contains("SHA-256"),
                "wrong transfer failure {err:#}"
            );
            let cache = root.join("dl/fastdl");
            assert_eq!(used(&cache)?, 0);
            let err = options
                .resolve_level(|| true)
                .err()
                .context("stale activation")?;
            ensure!(
                err.to_string().contains("changed during download"),
                "expected rotation {err:#}"
            );
            assert_eq!(used(&cache)?, 0);
            let mut level = options.resolve_level(|| true)?;
            assert_eq!(fs::read(&level.path)?, raw);
            assert_eq!(
                fs::read(level.cooked.as_ref().context("missing cooked")?)?,
                cooked
            );
            let cached = options.resolve_level(|| true)?;
            assert_eq!(cached.path, level.path);
            let (_, client, _) = play::load(&options, &mut level)?;
            assert_eq!(level.decoded.reads.sim, 1);
            assert_eq!(arena.identity, client.identity);
            let remote = Remote::connect_as(
                addr,
                &options.name,
                client.identity,
                &client.map,
                options.ticket()?.as_ref(),
                || true,
            )?;
            assert_eq!(remote.info.map.as_str(), "surf_after");
            assert_eq!(arena.map.collision.content, client.map.collision.content);
            assert!(Catalog::scan(&options.maps_dir)?.files().is_empty());
            drop(remote);
            Ok(())
        })();
        done.store(true, Ordering::Release);
        let checked = server.join();
        result?;
        checked.map_err(|_| anyhow::anyhow!("loopback failed"))??;
        Ok(())
    })
}

#[test]
fn address_guard_limits_cancel_and_ownership() -> Result<()> {
    for s in [
        "10.1.1.1",
        "127.0.0.1",
        "::1",
        "fc00::1",
        "fe80::2",
        "::ffff:192.168.1.2",
        "::",
        "169.254.169.254",
        "100.88.2.2",
        "ff02::1",
    ] {
        assert!(!PublicOnly(false).permits(s.parse()?));
    }
    assert!(PublicOnly(false).permits("8.8.8.8".parse()?));
    assert!(PublicOnly(true).permits("127.0.0.1".parse()?));
    assert!(!PublicOnly(true).permits("10.0.0.1".parse()?));
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let url = format!("http://{}/file", listener.local_addr()?);
    assert!(agent(false).get(&url).call().is_err());
    let file = Download {
        format: Format::Bsp,
        bytes: 3,
        sha256: Sha256::digest(b"abc").into(),
        url: url.clone(),
        rights: "fixture".into(),
    };
    assert!(transfer(&b"abc"[..], std::io::sink(), &file, &|| false).is_err());
    assert!(transfer(&b"abcd"[..], std::io::sink(), &file, &|| true).is_err());
    assert!(transfer(&b"ab"[..], std::io::sink(), &file, &|| true).is_err());
    assert!(
        Download {
            bytes: (512 << 20) + 1,
            ..file.clone()
        }
        .validate()
        .is_err()
    );
    let root = directory()?;
    let mut dl = FastDl {
        enabled: true,
        allow_loopback: true,
        quota_mib: 0,
    };
    assert!(dl.stage(&root, &file, &|| true).is_err());
    dl.quota_mib = 1;
    std::thread::scope(|scope| -> Result<()> {
        let worker=scope.spawn(||->Result<()>{
            let (mut peer,_)=listener.accept()?;
            let mut req=[0;2048];let _=peer.read(&mut req)?;
            write!(peer,"HTTP/1.1 302 Found\r\nLocation: {url}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")?;
            Ok(())
        });
        let err = dl
            .stage(&root, &file, &|| true)
            .err()
            .context("accepted redirect")?;
        assert!(err.to_string().contains("redirect"), "{err:#}");
        worker.join().unwrap()
    })?;
    Ok(())
}

#[test]
fn visual_pair_with_no_bsp_checks_rights_before_activation() -> Result<()> {
    use carve_vis::scene::{Scene, cooked as visual};
    let root = directory()?;
    let path = root.join("surf_test.bsp");
    fs::write(&path, floor())?;
    let arena = Arena::open(&path, None)?;
    let mut bsp = Bsp::open(&path)?;
    let scene = Scene::load(&mut bsp, None, 1024)?;
    let rights = "carve fixture";
    let source = cooked::Source {
        directory: arena.identity.directory,
        gameplay: arena.identity.gameplay,
        supplement: 0,
    };
    let sim = cooked::cook(
        &bsp.level()?,
        source,
        cooked::Provenance::Distributable(rights.into()),
    )?;
    let s = Server::new(
        arena.clone(),
        Physics::SURF,
        Box::new(carve_db::Sqlite::memory()?),
    )?;
    let info = Dedicated::bind(s, "127.0.0.1:0".parse()?)?.info();
    let cache = root.join("dl");
    fs::create_dir_all(&cache)?;
    let spec = |format: Format, b: &[u8]| -> Result<Download> {
        let sha256 = Sha256::digest(b).into();
        fs::write(
            cache.join(format!(
                "{}.{}",
                carve_db::blob::hex(sha256),
                format.extension()
            )),
            b,
        )?;
        Ok(Download {
            format,
            bytes: b.len() as u64,
            sha256,
            url: "https://example.org/fixture".into(),
            rights: rights.into(),
        })
    };
    let prefs = FastDl {
        enabled: true,
        ..Default::default()
    };
    for (provenance, valid) in [
        (visual::Provenance::LocalCache, false),
        (visual::Provenance::ClearedCommunity("other".into()), false),
        (visual::Provenance::OriginalCc0(rights.into()), true),
    ] {
        let content = arena.map.collision.content;
        let vis = visual::encode(
            &scene,
            &visual::Identity {
                source,
                content,
                provenance,
            },
        )?;
        let manifest = Manifest {
            content,
            course: [0; 32],
            rules: [0; 32],
            files: vec![spec(Format::CvmapSim, &sim)?, spec(Format::CvmapVis, &vis)?],
        };
        assert_eq!(
            Manifest::decode(&manifest.encode()?),
            Some(manifest.clone())
        );
        let mut duplicate = manifest.clone();
        duplicate.files.push(manifest.files[0].clone());
        assert!(duplicate.encode().is_err());
        let ready = prefs.fetch(&cache, None, info, &manifest, || true, || Ok(info));
        if valid {
            let pair = ready?;
            let unlicensed = cooked::cook(&bsp.level()?, source, cooked::Provenance::LocalCache)?;
            let mut unsafe_source = manifest.clone();
            unsafe_source.files[0] = spec(Format::CvmapSim, &unlicensed)?;
            let denied = prefs
                .fetch(&cache, None, info, &unsafe_source, || true, || Ok(info))
                .err()
                .context("accepted local simulation")?;
            ensure!(denied.to_string().contains("provenance"), "{denied:#}");
            let mut wrong = manifest.clone();
            wrong.content.supplement_sha256[0] ^= 1;
            assert!(
                prefs
                    .fetch(&cache, None, info, &wrong, || true, || Ok(info))
                    .is_err()
            );
            let mut oversize = manifest.clone();
            oversize.files[0].rights = "é".repeat(96) + "x";
            assert!(oversize.encode().is_err());
            let options = Options::parse(vec![
                "--no-config".into(),
                "--no-game".into(),
                pair.path.into_os_string(),
                "--sim".into(),
                pair.cooked.context("sim")?.into_os_string(),
            ])?
            .context("no opts")?;
            assert!(options.no_game && options.game.is_none());
            let mut level = options.resolve_level(|| true)?;
            level.decoded = pair.data;
            let (visual, loaded, mount) = play::load(&options, &mut level)?;
            assert_eq!((level.decoded.reads.sim, level.decoded.reads.vis), (1, 1));
            assert!(level.decoded.sim.is_none() && level.decoded.vis.is_none());
            println!(
                "FastDL activation sim_decodes={} visual_decodes={}",
                level.decoded.reads.sim, level.decoded.reads.vis
            );
            assert_eq!(mount.stats.indexed, 0);
            assert_eq!(visual.vertices.len(), scene.vertices.len());
            assert_eq!(loaded.identity, arena.identity);
        } else {
            let error = ready.err().context("accepted local visual")?;
            ensure!(error.to_string().contains("provenance"), "{error:#}");
        }
    }
    Ok(())
}
