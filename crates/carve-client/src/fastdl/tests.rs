use super::*;
use crate::{options::Options, play};
use carve_bsp::{Bsp, collision::cooked, lump::*};
use carve_net::{Remote, auth};
use carve_server::{Arena, Asset, Catalog, Server, ServerConfig, ServerRuntime};
use carve_sim::Physics;
use std::{
    net::TcpListener,
    sync::atomic::{AtomicBool, Ordering},
    time::Instant,
};

// Production permits one FastDL reservation at a time in this process.
static DOWNLOAD: std::sync::Mutex<()> = std::sync::Mutex::new(());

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
    let _reservation = DOWNLOAD.lock().unwrap();
    let root = directory()?;
    let rights = "original unit test arena";
    let level = |name: &str, revision: u8| -> Result<_> {
        let mut raw = floor();
        // A different spawn keeps the two gameplay digests distinct. The
        // live catalog pins both generations during the transfer.
        let spawn = raw
            .windows(5)
            .position(|s| s == b"0 0 1")
            .context("fixture spawn")?;
        raw[spawn + 4] = b'0' + revision;
        let path = root.join(format!("{name}.bsp"));
        fs::write(&path, &raw)?;
        let arena = Arena::open(&path, None)?;
        let mut bsp = Bsp::open(&path)?;
        let cooked = cooked::cook(
            &bsp.level()?,
            cooked::Source {
                directory: arena.identity.directory,
                gameplay: arena.identity.gameplay,
                supplement: 0,
            },
            cooked::Provenance::Distributable(rights.into()),
        )?;
        Ok((raw, cooked, arena))
    };
    let (old, old_cooked, _) = level("surf_test", 1)?;
    let (raw, cooked, arena) = level("surf_after", 2)?;
    let issuer = auth::Issuer::generate()?;
    issuer
        .mint(103, "example", "test", "dev", "carve", auth::now() + 60)?
        .save(&root.join("test.ticket"))?;
    let mut s = ServerConfig {
        bind: "127.0.0.1:0".parse()?,
        competition: Some(carve_plugins::NetworkCompetition::Practice),
        maps_dir: root.clone(),
        database: root.join("test.sqlite"),
        cache_enabled: false,
        mapcycle: vec!["surf_test".into(), "surf_after".into()],
        ..Default::default()
    };
    s.hub.key_file = root.join("hub.seed");
    s.hub.countdown_seconds = 1;
    s.auth.issuer = issuer.public_key();
    s.auth.allow_guest = false;
    let web = TcpListener::bind("127.0.0.1:0")?;
    web.set_nonblocking(true)?;
    let http = web.local_addr()?;
    for (map, bsp, sim) in [
        ("surf_test", &old, &old_cooked),
        ("surf_after", &raw, &cooked),
    ] {
        for (format, data) in [(Format::Bsp, bsp), (Format::CvmapSim, sim)] {
            s.fastdl.push(Asset {
                map: map.into(),
                format,
                bytes: data.len() as u64,
                sha256: carve_db::blob::hex(Sha256::digest(data).into()),
                url: format!("http://{http}/{}", format.extension()),
                rights: rights.into(),
            });
        }
    }
    let mut d = ServerRuntime::bind(s.prepare(Some("surf_test"), None)?)?;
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
                    stream.set_nonblocking(false)?;
                    stream.set_read_timeout(Some(Duration::from_secs(2)))?;
                    let mut buf = [0; 2048];
                    let n = stream.read(&mut buf)?;
                    let is_bsp = buf[..n].starts_with(b"GET /bsp ");
                    let (bsp, sim) = if requests < 3 {
                        (&old, &old_cooked)
                    } else {
                        (&raw, &cooked)
                    };
                    let mut data = if is_bsp { bsp.clone() } else { sim.clone() };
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
                        d.request("surf_after")?;
                        while !d
                            .info()
                            .is_some_and(|info| info.map.as_str() == "surf_after")
                        {
                            ensure!(
                                start.elapsed() < Duration::from_secs(10),
                                "rotation timeout"
                            );
                            d.step(Instant::now())?;
                            std::thread::sleep(Duration::from_millis(1));
                        }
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
    let _reservation = DOWNLOAD.lock().unwrap();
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
    let info = ServerRuntime::single(s, "127.0.0.1:0".parse()?)?
        .info()
        .context("missing world")?;
    let cache = root.join("dl/fastdl");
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
            let mut s = Server::new(
                arena.clone(),
                Physics::SURF,
                Box::new(carve_db::Sqlite::memory()?),
            )?;
            s.auth.allow_guest = true;
            s.downloads = manifest.files.clone();
            let mut d = ServerRuntime::single(s, "127.0.0.1:0".parse()?)?;
            let options = Options::parse(vec![
                "--no-config".into(),
                "--no-game".into(),
                "--no-cfg".into(),
                "--cache".into(),
                root.join("dl").into(),
                "--maps-dir".into(),
                root.join("empty").into(),
                "--connect".into(),
                d.local_addr()?.to_string().into(),
            ])?
            .context("no opts")?;
            assert!(options.no_game && options.game.is_none());
            let stop = AtomicBool::new(false);
            let mut level = std::thread::scope(|scope| -> Result<_> {
                let worker = scope.spawn(|| -> Result<()> {
                    let start = Instant::now();
                    while !stop.load(Ordering::Acquire) && start.elapsed() < Duration::from_secs(8)
                    {
                        d.poll()?;
                        std::thread::sleep(Duration::from_micros(300));
                    }
                    Ok(())
                });
                let resolved = options.resolve_level(|| true);
                stop.store(true, Ordering::Release);
                worker
                    .join()
                    .map_err(|_| anyhow::anyhow!("FastDL server stopped"))??;
                resolved
            })?;
            assert_eq!(level.visual, pair.visual);
            assert_eq!(level.cooked, pair.cooked);
            assert!(level.decoded.sim.is_some() && level.decoded.vis.is_some());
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

#[test]
fn private_pair_first_play_rejoin_and_changed_sources() -> Result<()> {
    use crate::{lobby::Lobby, options::MapIssue};
    let root = directory()?;
    let maps = root.join("empty");
    let path = maps.join("surf_test.bsp");
    let original = floor();
    fs::write(&path, &original)?;
    let dir = root.join("cache");
    let mut opts = Options::parse(vec![
        "--no-config".into(),
        "--no-game".into(),
        "--no-cfg".into(),
        "--maps-dir".into(),
        maps.clone().into(),
        "--cache".into(),
        dir.clone().into(),
        path.clone().into(),
    ])?
    .context("no options")?;
    let mut initial = opts.resolve_level(|| true)?;
    let (_, arena, _) = play::load(&opts, &mut initial)?;
    let r = &initial.decoded.reads;
    assert_eq!((r.cooks, r.bsp, r.sim, r.vis), (1, 1, 0, 0));
    let entry = dir
        .join("local-v1")
        .read_dir()?
        .next()
        .context("missing local pair")??
        .path();
    let scene = entry.join("level.cvmap-vis");
    assert_eq!(
        cooked::open(&entry.join("level.cvmap-sim"))?.1.provenance,
        cooked::Provenance::LocalCache
    );
    assert_eq!(
        carve_vis::scene::cooked::open(&scene)?
            .1
            .identity
            .provenance,
        carve_vis::scene::cooked::Provenance::LocalCache
    );
    let mut game = Server::new(
        arena.clone(),
        Physics::SURF,
        Box::new(carve_db::Sqlite::memory()?),
    )?;
    game.auth.allow_guest = true;
    let mut host = ServerRuntime::single(game, "127.0.0.1:0".parse()?)?;
    assert!(
        !host
            .info()
            .context("missing world")?
            .has(carve_net::ServerInfo::FASTDL)
    );
    let addr = host.local_addr()?;
    opts.select_remote(addr);
    let stop = AtomicBool::new(false);
    std::thread::scope(|scope| -> Result<()> {
        let worker = scope.spawn(|| -> Result<()> {
            let deadline = Instant::now() + Duration::from_secs(12);
            while Instant::now() < deadline && !stop.load(Ordering::Acquire) {
                host.poll()?;
                std::thread::sleep(Duration::from_micros(300));
            }
            Ok(())
        });
        let result = (|| -> Result<()> {
            let mut second = opts.resolve_level(|| true)?;
            let (_, client, _) = play::load(&opts, &mut second)?;
            let r = &second.decoded.reads;
            assert_eq!((r.cooks, r.bsp, r.sim, r.vis), (0, 0, 1, 1));
            let original_hash = arena.map.collision.content;
            assert_eq!(second.expected, Some(original_hash));
            assert_eq!(client.map.collision.content, original_hash);
            let player =
                Remote::connect_as(addr, &opts.name, client.identity, &client.map, None, || {
                    true
                })?;
            drop(player);

            // The compact discovery identity alone must never suffice.
            let mut bad = opts.resolve_level(|| true)?;
            bad.expected.as_mut().context("expected")?.supplement_sha256[0] ^= 1;
            let error = play::load(&opts, &mut bad)
                .err()
                .context("accepted wrong supplement")?;
            assert!(error.downcast_ref::<MapIssue>().is_some_and(|e| e.mismatch));

            let mut broken = fs::read(&scene)?;
            broken[18] ^= 1;
            fs::write(&scene, broken)?;
            let mut repair = opts.resolve_level(|| true)?;
            play::load(&opts, &mut repair)?;
            assert_eq!(repair.decoded.reads.cooks, 1);
            carve_vis::scene::cooked::open(&scene)?;

            let mut revision = original.clone();
            let at = revision
                .windows(5)
                .position(|w| w == b"0 0 1")
                .context("spawn")?;
            revision[at + 4] = b'2';
            fs::write(&path, &revision)?;
            let mut updated = opts.resolve_level(|| true)?;
            let error = play::load(&opts, &mut updated)
                .err()
                .context("accepted changed spawn")?;
            assert!(error.downcast_ref::<MapIssue>().is_some_and(|e| e.mismatch));
            assert_eq!(updated.decoded.reads.cooks, 0);
            assert_eq!(updated.decoded.reads.bsp, 1);

            fs::remove_file(&path)?;
            let error = opts
                .resolve_level(|| true)
                .err()
                .context("missing map accepted")?;
            let issue = error
                .downcast_ref::<MapIssue>()
                .context("missing map screen")?;
            assert!(!issue.mismatch);
            assert_eq!(issue.map, "surf_test");
            assert_eq!(
                issue.expected,
                carve_db::blob::hex(original_hash.map_sha256)
            );
            assert_eq!(issue.searched, [maps.display().to_string()]);
            let mut lobby = Lobby::new(opts.clone());
            lobby.load_error(error);
            assert!(lobby.map_issue.is_some());
            lobby.key(winit::keyboard::KeyCode::Escape, None, false);
            assert!(lobby.map_issue.is_none());
            assert!(!dir.join("fastdl").exists());
            println!(
                "LocalCache cooks=1 rejoin_bsp=0 repair=1 checked_sha=2 missing=1 mismatched=2 public=0"
            );
            Ok(())
        })();
        stop.store(true, Ordering::Release);
        worker
            .join()
            .map_err(|_| anyhow::anyhow!("host stopped"))??;
        result
    })
}

#[test]
#[ignore = "explicit headless GPU receipt"]
fn map_help_render() -> Result<()> {
    use crate::{
        lobby::Lobby,
        options::MapIssue,
        render::{Gpu, Target, hud::Hud},
    };
    let output = PathBuf::from(std::env::var("CARVE_MAP_HELP_DIR")?);
    fs::create_dir_all(&output)?;
    let gpu = Gpu::new(&wgpu::Instance::default(), None, true)?;
    let opts = Options::parse(vec![
        "--no-config".into(),
        "--no-game".into(),
        "--no-cfg".into(),
    ])?
    .context("options")?;
    let mut lobby = Lobby::new(opts);
    for mismatch in [false, true] {
        let (w, h) = if mismatch { (1280, 720) } else { (800, 450) };
        let target = Target::new(&gpu, w, h)?;
        let mut hud = Hud::menu(&gpu, Target::FORMAT, [w, h])?;
        lobby.map_issue = Some(MapIssue {
            map: "surf_example".into(),
            expected: carve_db::blob::hex(Sha256::digest(b"map").into()),
            supplement: mismatch.then(|| carve_db::blob::hex(Sha256::digest(b"props").into())),
            searched: vec![
                "maps".into(),
                "Steam/steamapps/common/Counter-Strike Source/cstrike/download/maps".into(),
                "Steam/steamapps/common/Counter-Strike Source/cstrike/maps".into(),
            ],
            mismatch,
        });
        hud.menu_frame(&gpu, &mut lobby, &target.color, &target.depth)?;
        assert_eq!(lobby.hits.len(), 1);
        target.save(
            &gpu,
            &output.join(if mismatch {
                "mismatch.png"
            } else {
                "missing.png"
            }),
        )?;
        let [x, y, _, _] = lobby.hits[0].bounds;
        lobby.pointer(x + 3., y + 4.);
        lobby.click(winit::event::MouseButton::Left);
        assert!(lobby.map_issue.is_none());
    }
    gpu.check()?;
    println!("Map help renders=2 errors={}", gpu.errors());
    Ok(())
}
