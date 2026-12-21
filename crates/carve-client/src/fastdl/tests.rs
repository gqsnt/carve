use super::*;
use crate::{
    options::Options,
    play,
    test_level::{directory, floor},
};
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
                sha256: carve_sim::manifest::hex(Sha256::digest(data).into()),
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
                    let mut n = 0;
                    while !buf[..n].windows(4).any(|s| s == b"\r\n\r\n") {
                        let read = stream.read(&mut buf[n..])?;
                        ensure!(read > 0, "missing or oversized HTTP headers");
                        n += read;
                    }
                    assert!(std::str::from_utf8(&buf[..n])?.lines().any(|line| {
                        line.eq_ignore_ascii_case(concat!(
                            "User-Agent: carve-client/",
                            env!("CARGO_PKG_VERSION")
                        ))
                    }));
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
            let total = (raw.len() + cooked.len()) as u64;
            let p = options.progress.snapshot();
            assert_eq!(
                (p.done_bytes, p.total_bytes, p.network_bytes),
                (total, total, total)
            );
            let cached = options.resolve_level(|| true)?;
            assert_eq!(cached.path, level.path);
            let p = options.progress.snapshot();
            assert_eq!(
                (p.done_bytes, p.total_bytes, p.network_bytes),
                (total, total, 0)
            );
            assert_eq!(p.phase, Phase::Verifying);
            // A matching local BSP removes exactly its own length.
            fs::create_dir_all(&options.maps_dir)?;
            let local = options.maps_dir.join("surf_after.bsp");
            fs::write(&local, &raw)?;
            let from_local = options.resolve_level(|| true)?;
            assert_eq!(from_local.path, local);
            let p = options.progress.snapshot();
            assert_eq!(
                (p.done_bytes, p.total_bytes, p.network_bytes),
                (cooked.len() as u64, cooked.len() as u64, 0)
            );
            fs::remove_file(local)?;
            let (_, client, _) = play::load(&options, &mut level)?;
            assert_eq!(level.decoded.reads.sim, 1);
            assert_eq!(arena.identity, client.identity);
            let remote = Remote::connect_as(
                addr,
                &options.name,
                client.identity,
                &client.map,
                options.ticket()?.as_ref(),
                &options.profile.hub_trust(addr)?,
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
    assert!(
        transfer(
            &b"abc"[..],
            std::io::sink(),
            &file,
            &LoadProgress::default(),
            &|| false
        )
        .is_err()
    );
    assert!(
        transfer(
            &b"abcd"[..],
            std::io::sink(),
            &file,
            &LoadProgress::default(),
            &|| true
        )
        .is_err()
    );
    assert!(
        transfer(
            &b"ab"[..],
            std::io::sink(),
            &file,
            &LoadProgress::default(),
            &|| true
        )
        .is_err()
    );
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
    assert!(
        dl.stage(&root, &file, &LoadProgress::default(), &|| true)
            .is_err()
    );
    dl.quota_mib = 1;
    std::thread::scope(|scope| -> Result<()> {
        let worker=scope.spawn(||->Result<()>{
            let (mut peer,_)=listener.accept()?;
            let mut req=[0;2048];let _=peer.read(&mut req)?;
            write!(peer,"HTTP/1.1 302 Found\r\nLocation: {url}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")?;
            Ok(())
        });
        let err = dl
            .stage(&root, &file, &LoadProgress::default(), &|| true)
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
                carve_sim::manifest::hex(sha256),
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
        let ready = prefs.fetch(
            &cache,
            None,
            Fetch {
                mounted: &[],
                info,
                manifest: &manifest,
                progress: &LoadProgress::default(),
            },
            || true,
            || Ok(info),
        );
        if valid {
            let pair = ready?;
            let unlicensed = cooked::cook(&bsp.level()?, source, cooked::Provenance::LocalCache)?;
            let mut unsafe_source = manifest.clone();
            unsafe_source.files[0] = spec(Format::CvmapSim, &unlicensed)?;
            let denied = prefs
                .fetch(
                    &cache,
                    None,
                    Fetch {
                        mounted: &[],
                        info,
                        manifest: &unsafe_source,
                        progress: &LoadProgress::default(),
                    },
                    || true,
                    || Ok(info),
                )
                .err()
                .context("accepted local simulation")?;
            ensure!(denied.to_string().contains("provenance"), "{denied:#}");
            let mut wrong = manifest.clone();
            wrong.content.supplement_sha256[0] ^= 1;
            assert!(
                prefs
                    .fetch(
                        &cache,
                        None,
                        Fetch {
                            mounted: &[],
                            info,
                            manifest: &wrong,
                            progress: &LoadProgress::default()
                        },
                        || true,
                        || Ok(info)
                    )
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
    assert_eq!(&fs::read(&scene)?[8..10], &4u16.to_le_bytes());
    // An intact pair in a superseded source-key directory must not be
    // mounted even if it is the only cached visual for the same map.
    let retired = entry.with_file_name("0".repeat(64));
    fs::rename(&entry, &retired)?;
    let mut stale = opts.resolve_level(|| true)?;
    play::load(&opts, &mut stale)?;
    let reads = &stale.decoded.reads;
    assert_eq!((reads.cooks, reads.bsp, reads.sim, reads.vis), (1, 1, 0, 0));
    assert_eq!(
        fs::read(&scene)?,
        fs::read(retired.join("level.cvmap-vis"))?
    );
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
            let player = Remote::connect_as(
                addr,
                &opts.name,
                client.identity,
                &client.map,
                None,
                &opts.profile.hub_trust(addr)?,
                || true,
            )?;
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
                carve_sim::manifest::hex(original_hash.map_sha256)
            );
            assert_eq!(issue.searched, [maps.display().to_string()]);
            let mut lobby = Lobby::new(opts.clone());
            lobby.load_error(error);
            assert!(matches!(
                lobby.dialog,
                Some(crate::lobby::SystemDialog::MapIssue(_))
            ));
            lobby.key(winit::keyboard::KeyCode::Escape, None, false);
            assert!(lobby.dialog.is_none());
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
        lobby.load_error(
            MapIssue {
                map: "surf_example".into(),
                expected: carve_sim::manifest::hex(Sha256::digest(b"map").into()),
                supplement: mismatch
                    .then(|| carve_sim::manifest::hex(Sha256::digest(b"props").into())),
                searched: vec![
                    "maps".into(),
                    "Steam/steamapps/common/Counter-Strike Source/cstrike/download/maps".into(),
                    "Steam/steamapps/common/Counter-Strike Source/cstrike/maps".into(),
                ],
                mismatch,
            }
            .into(),
        );
        let (_, layout) = hud.menu_frame(&gpu, &lobby, &target.color, &target.depth)?;
        assert!(lobby.submitted(layout, [w, h], None));
        assert_eq!(lobby.hits.len(), 3);
        target.save(
            &gpu,
            &output.join(if mismatch {
                "mismatch.png"
            } else {
                "missing.png"
            }),
        )?;
        let [x, y, _, _] = lobby
            .hits
            .iter()
            .find(|h| h.action == crate::lobby::Action::Back)
            .context("Back")?
            .bounds;
        lobby.pointer(x + 3., y + 4.);
        lobby.click(winit::event::MouseButton::Left);
        assert!(lobby.dialog.is_none());
    }
    gpu.check()?;
    println!("Map help renders=2 errors={}", gpu.errors());
    Ok(())
}

/// A single stored ZIP member containing an original one-pixel RGBA texture.
/// Only the PAK lump and its directory entry change.
fn textured_floor() -> Vec<u8> {
    let name = b"materials/test/swatch.vtf";
    let mut image = [0u8; 68];
    image[..4].copy_from_slice(b"VTF\0");
    image[4] = 7;
    image[12] = 64;
    for offset in [16, 18, 24, 56] {
        image[offset] = 1;
    }
    image[57..61].fill(255);
    image[64..].copy_from_slice(&[42, 87, 192, 255]);

    let mut entry = vec![20, 0, 0, 0, 0, 0, 0, 0, 0, 0];
    entry.extend(crc32fast::hash(&image).to_le_bytes());
    entry.extend((image.len() as u32).to_le_bytes().repeat(2));
    entry.extend((name.len() as u16).to_le_bytes());
    entry.extend([0, 0]);
    let mut pak = b"PK\x03\x04".to_vec();
    pak.extend(&entry);
    pak.extend(name);
    pak.extend(image);
    let central = pak.len() as u32;
    pak.extend(b"PK\x01\x02\x14\x00");
    pak.extend(&entry);
    pak.extend([0; 14]);
    pak.extend(name);
    let size = pak.len() as u32 - central;
    pak.extend(b"PK\x05\x06\0\0\0\0\x01\0\x01\0");
    pak.extend(size.to_le_bytes());
    pak.extend(central.to_le_bytes());
    pak.extend([0, 0]);
    let mut raw = floor();
    let at = 8 + 16 * PAK;
    let offset = raw.len() as u32;
    raw[at..at + 4].copy_from_slice(&offset.to_le_bytes());
    raw[at + 4..at + 8].copy_from_slice(&(pak.len() as u32).to_le_bytes());
    raw.extend(pak);
    raw
}

#[test]
fn texture_repack_joins_but_changed_plane_or_hull_gets_typed_map_mismatch() -> Result<()> {
    use carve_bsp::{
        Bounds, Vec3,
        collision::{Hull, Plane},
    };
    use carve_net::{NetError, RejectReason};
    let root = directory()?;
    let original = root.join("surf_test.bsp");
    let repack = root.join("empty/surf_test.bsp");
    fs::write(&original, floor())?;
    fs::write(&repack, textured_floor())?;
    let mut assets = carve_assets::Assets::default();
    assets.mount_bsp(&repack)?;
    let vtf = assets.surface("materials/test/swatch.vtf", 0, 16)?;
    assert_eq!(
        vtf.mip(0).context("missing pixel")?.rgba8()?,
        [42, 87, 192, 255]
    );
    let arena = Arena::open(&original, None)?;
    let hull = Hull {
        bounds: Bounds::new(Vec3::splat(-1.), Vec3::ONE),
        planes: [Vec3::X, Vec3::Y, Vec3::Z]
            .into_iter()
            .flat_map(|axis| [axis, -axis])
            .map(|normal| Plane {
                normal,
                distance: 1.,
            })
            .collect(),
    };
    let supplement = Arena::compile(&original, Bsp::open(&original)?, vec![hull])?;
    assert_eq!(
        arena.identity.gameplay_sha256,
        supplement.identity.gameplay_sha256
    );
    assert_ne!(
        arena.identity.supplement_sha256,
        supplement.identity.supplement_sha256
    );
    let mut changed = floor();
    let at = 8 + 16 * PLANES;
    let plane = u32::from_le_bytes(changed[at..at + 4].try_into()?) as usize;
    changed[plane + 12..plane + 16].copy_from_slice(&240f32.to_le_bytes());
    let other = root.join("other.bsp");
    fs::write(&other, changed)?;
    let geometry = Arena::open(&other, None)?;
    assert_eq!(geometry.identity.directory, arena.identity.directory);
    assert_ne!(
        geometry.identity.gameplay_sha256,
        arena.identity.gameplay_sha256
    );
    let server = Server::new(
        arena.clone(),
        Physics::SURF,
        Box::new(carve_db::Sqlite::memory()?),
    )?;
    let mut hub = ServerRuntime::single(server, "127.0.0.1:0".parse()?)?;
    let addr = hub.local_addr()?;
    let key = hub.public_key();
    let opts = Options::parse(vec![
        "--no-config".into(),
        "--no-game".into(),
        "--no-cfg".into(),
        "--maps-dir".into(),
        root.join("empty").into(),
        "--cache".into(),
        root.join("cache").into(),
        "--connect".into(),
        addr.to_string().into(),
    ])?
    .context("no options")?;
    std::thread::scope(|s| -> Result<()> {
        let worker = s.spawn(|| -> Result<()> {
            let mut level = opts.resolve_level(|| true)?;
            assert_eq!(level.hub_key, Some(key));
            assert_eq!(level.path, repack);
            let (_, client, _) = play::load(&opts, &mut level)?;
            assert_ne!(arena.identity.directory, client.identity.directory);
            assert!(arena.identity.same_gameplay(client.identity));
            let trust = opts.profile.hub_trust(addr)?;
            assert_eq!(trust, auth::HubTrust::Tofu { known: Some(key) });
            let remote = Remote::connect(addr, "runner", client.identity, &client.map, &trust)?;
            assert_eq!(remote.info.identity, arena.identity);
            for wrong in [geometry, supplement] {
                assert!(matches!(
                    Remote::connect(addr, "runner", wrong.identity, &wrong.map, &trust),
                    Err(NetError::Rejected {
                        reason: RejectReason::MapMismatch,
                        ..
                    })
                ));
            }
            Ok(())
        });
        let start = Instant::now();
        while !worker.is_finished() {
            hub.poll()?;
            ensure!(
                start.elapsed() < Duration::from_secs(12),
                "repack join timed out"
            );
            std::thread::yield_now();
        }
        worker.join().ok().context("client panicked")??;
        assert_eq!(hub.traffic().joined, 1);
        assert_eq!(hub.traffic().exchanges, 2); // catalog + Join
        Ok(())
    })
}

#[test]
fn fastdl_and_resume_keep_the_original_signer_during_dual_pin_rotation() -> Result<()> {
    use carve_net::{HubTrust, NetError};

    let _reservation = DOWNLOAD.lock().unwrap();
    let root = directory()?;
    let raw = floor();
    let bsp = root.join("surf_test.bsp");
    fs::write(&bsp, &raw)?;
    let arena = Arena::open(&bsp, None)?;
    let socket = std::net::UdpSocket::bind("127.0.0.1:0")?;
    let addr = socket.local_addr()?;
    let web = TcpListener::bind("127.0.0.1:0")?;
    web.set_nonblocking(true)?;
    let make = || -> Result<ServerRuntime> {
        let mut world = Server::new(
            arena.clone(),
            Physics::SURF,
            Box::new(carve_db::Sqlite::memory()?),
        )?;
        world.downloads.push(Download {
            format: Format::Bsp,
            bytes: raw.len() as u64,
            sha256: Sha256::digest(&raw).into(),
            url: format!("http://{}/bsp", web.local_addr()?),
            rights: "original test fixture".into(),
        });
        ServerRuntime::on_socket(world, socket.try_clone()?, "Hub")
    };
    let mut before = make()?;
    let mut after = make()?;
    let a = before.public_key();
    let b = after.public_key();
    assert_ne!(a, b);
    let cfg = root.join("client.toml");
    let prefs = "name='test'\nsteam_autodiscovery=false\nmaps_dir='empty'\ncache='dl'\n[fastdl]\nallow_loopback=true\n";
    let options = || -> Result<Options> {
        Options::parse(vec![
            "--config".into(),
            cfg.clone().into(),
            "--connect".into(),
            addr.to_string().into(),
        ])?
        .context("no options")
    };
    let mismatch = |e: anyhow::Error| {
        assert!(
            matches!(
                e.downcast_ref::<NetError>(),
                Some(NetError::HubIdentityMismatch)
            ),
            "{e:#}"
        );
    };
    std::thread::scope(|s| -> Result<()> {
        let worker = s.spawn(|| -> Result<()> {
            fs::write(&cfg, prefs)?;
            let first = options()?;
            let trust = first.profile.hub_trust(addr)?;
            assert_eq!(trust, HubTrust::first_contact());
            let session = Remote::connect(addr, "test", arena.identity, &arena.map, &trust)?;
            let prior = session.resume().context("missing grant")?;
            first.profile.remember_hub(addr, prior.server())?;
            fs::write(
                &cfg,
                format!(
                    "{prefs}[pinned_hubs]\n'{addr}' = ['{}', '{}']\n",
                    carve_sim::manifest::hex(a),
                    carve_sim::manifest::hex(b)
                ),
            )?;
            let dual = options()?;
            assert_eq!(dual.profile.hub_trust(addr)?, HubTrust::Pinned(vec![a, b]));
            // The server changes between the initial catalog and the last byte.
            mismatch(
                dual.resolve_level(|| true)
                    .err()
                    .context("accepted changed signer")?,
            );
            assert_eq!(used(&root.join("dl/fastdl"))?, 0);
            mismatch(
                dual.resolve_world(Some(prior), || true)
                    .err()
                    .context("moved grant across keys")?,
            );
            // A fresh Join may use the other pin. A remembered community key cannot.
            let level = dual.resolve_level(|| true)?;
            assert_eq!(level.hub_key, Some(b));
            assert_eq!(fs::read(level.path)?, raw);
            fs::write(&cfg, prefs)?;
            let saved = options()?;
            assert_eq!(
                saved.profile.hub_trust(addr)?,
                HubTrust::Tofu { known: Some(a) }
            );
            mismatch(
                saved
                    .resolve_level(|| true)
                    .err()
                    .context("replaced TOFU signer")?,
            );
            Ok(())
        });
        let start = Instant::now();
        let mut requests = 0;
        while !worker.is_finished() {
            ensure!(
                start.elapsed() < Duration::from_secs(12),
                "rotation timeout"
            );
            if requests == 0 {
                before.poll()?;
            } else {
                after.poll()?;
            }
            if let Ok((mut stream, _)) = web.accept() {
                stream.set_nonblocking(false)?;
                stream.set_read_timeout(Some(Duration::from_secs(2)))?;
                let mut buf = [0; 2048];
                ensure!(stream.read(&mut buf)? > 0, "missing request");
                requests += 1;
                write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    raw.len()
                )?;
                stream.write_all(&raw)?;
            }
            std::thread::yield_now();
        }
        worker.join().ok().context("client panicked")??;
        assert_eq!(requests, 2);
        Ok(())
    })
}

#[test]
#[ignore = "real 123-second throttled HTTP response on loopback"]
fn streaming_for_more_than_120_seconds_keeps_making_progress() -> Result<()> {
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let data: Vec<u8> = (0..=41).collect();
    let file = Download {
        format: Format::Bsp,
        bytes: data.len() as u64,
        sha256: Sha256::digest(&data).into(),
        url: format!("http://{}/fixture", listener.local_addr()?),
        rights: "test".into(),
    };
    let root = directory()?;
    let progress = LoadProgress::default();
    progress.begin(file.bytes);
    let start = Instant::now();
    std::thread::scope(|s| -> Result<()> {
        let http = s.spawn(|| -> Result<()> {
            let (mut stream, _) = listener.accept()?;
            stream.set_read_timeout(Some(Duration::from_secs(3)))?;
            let _ = stream.read(&mut [0; 2048])?;
            write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                data.len()
            )?;
            for &byte in &data {
                if byte > 0 {
                    std::thread::sleep(Duration::from_secs(3));
                    let p = progress.snapshot();
                    assert_eq!(p.phase, Phase::Downloading);
                    assert_eq!(p.done_bytes, u64::from(byte));
                }
                stream.write_all(&[byte])?;
            }
            Ok(())
        });
        let dl = FastDl {
            allow_loopback: true,
            ..Default::default()
        };
        let staged = dl.stage(&root, &file, &progress, &|| true)?;
        http.join()
            .map_err(|_| anyhow::anyhow!("HTTP worker failed"))??;
        assert_eq!(fs::read(staged.commit()?)?, data);
        assert!(start.elapsed() > Duration::from_secs(120));
        let p = progress.snapshot();
        assert_eq!(p.total_bytes, file.bytes);
        assert_eq!(p.network_bytes, file.bytes);
        assert_eq!(p.done_bytes, file.bytes);
        println!("streaming progress {p:?}, elapsed {:?}", start.elapsed());
        Ok(())
    })
}

#[test]
fn headers_and_body_have_distinct_stall_limits() {
    let a = agent(true);
    assert_eq!(
        a.config().timeouts().recv_response,
        Some(Duration::from_secs(10))
    );
    assert_eq!(a.config().timeout_per_read(), Some(Duration::from_secs(5)));
}

#[test]
fn quota_evicts_oldest_verified_artifacts_only() -> Result<()> {
    let dir = directory()?;
    let put = |name: &str, time| -> Result<_> {
        let path = dir.join(name);
        let mut f = File::create(&path)?;
        f.write_all(&[0; 100])?;
        f.set_modified(std::time::UNIX_EPOCH + Duration::from_secs(time))?;
        Ok(path)
    };
    let artifact = |id, ext: &str, time| put(&format!("{id:064x}.{ext}"), time);
    let active = artifact(1, "bsp", 1)?;
    let staged = put(".download.42.part", 2)?;
    let other = put("user.bsp", 3)?;
    let selected = artifact(2, "cvmap-sim", 4)?;
    let latest = artifact(3, "cvmap-vis", 30)?;
    let oldest = artifact(4, "bsp", 10)?;
    let second = artifact(5, "cvmap-sim", 20)?;
    let pins = [active.as_path(), selected.as_path()];
    assert!(make_room(&dir, 700, 701, &pins).is_err());
    assert!(make_room(&dir, 700, 301, &pins).is_err());
    assert_eq!(used(&dir)?, 700);
    make_room(&dir, 700, 100, &pins)?;
    assert!(!oldest.exists() && second.exists() && latest.exists());
    make_room(&dir, 700, 201, &pins)?;
    assert!(!second.exists() && !latest.exists());
    assert!(active.exists() && staged.exists() && selected.exists() && other.exists());
    assert_eq!(used(&dir)?, 400);
    Ok(())
}
