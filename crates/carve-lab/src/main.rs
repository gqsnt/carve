use anyhow::{Context, Result, bail, ensure};
use carve_lab::demo::Demo;
use std::path::Path;

fn export_inputs(
    path: &Path,
    proof: &[u8],
    verified: &carve_plugins::cin::Verification,
    commands: &[carve_sim::UserCmd],
) -> Result<()> {
    use carve_db::blob::hex;
    use sha2::{Digest, Sha256};
    use std::{
        fs::File,
        io::{BufWriter, Write},
    };
    ensure!(
        commands.len() == verified.applied as usize,
        "command count mismatch"
    );
    // Open only after the full deterministic replay and any database match.
    // A mistyped destination must never replace a source or earlier export.
    let mut out = BufWriter::new(File::create_new(path).context("create new CSV output")?);
    let mut write = || -> Result<()> {
        writeln!(
            out,
            "# sim_version={}",
            verified.manifest.sim_version.name()
        )?;
        writeln!(
            out,
            "# course_sha256={}",
            hex(verified.manifest.course_sha256)
        )?;
        writeln!(out, "# rules_sha256={}", hex(verified.run.board.rules))?;
        writeln!(out, "# proof_sha256={}", hex(Sha256::digest(proof).into()))?;
        writeln!(out, "tick,yaw,pitch,yaw_delta,forward,side,up,buttons")?;
        let mut previous = None;
        for (tick, c) in commands.iter().enumerate() {
            let delta =
                previous.map_or(0., |yaw: f32| (c.yaw - yaw + 180.).rem_euclid(360.) - 180.);
            previous = Some(c.yaw);
            writeln!(
                out,
                "{tick},{},{},{delta},{},{},{},{}",
                c.yaw, c.pitch, c.forward, c.side, c.up, c.buttons
            )?;
        }
        out.flush()?;
        Ok(())
    };
    let result = write();
    drop(out);
    if result.is_err() {
        let _ = std::fs::remove_file(path);
    }
    result
}

fn main() -> Result<()> {
    carve_sim::check_environment()?;
    let mut args = std::env::args_os().skip(1);
    let command = args.next().context("usage: carve-lab demo-info <path>")?;
    if command == "seed-pool" {
        return carve_lab::zones::seed_pool(args);
    }
    if command == "replay-load" {
        return carve_lab::load::replay(args);
    }
    if command == "mint-token" {
        use carve_net::auth::{Issuer, now};
        let key=args.next().context("mint-token <issuer.seed> <client.ticket> <id> <provider> <display_name> <audience> [lifetime_seconds] [kid] [iss] [steam_id64]")?;
        let output = args.next().context("missing output ticket")?;
        let mut values = args.map(|v| {
            v.into_string()
                .map_err(|_| anyhow::anyhow!("expected UTF-8"))
        });
        let id = values
            .next()
            .context("missing positive account ID")??
            .parse()?;
        let provider = values.next().context("missing provider")??;
        let name = values.next().context("missing display name")??;
        let aud = values.next().context("missing audience")??;
        let expiry = now()
            .checked_add(values.next().transpose()?.map_or(Ok(3600), |s| s.parse())?)
            .context("invalid lifetime")?;
        let kid = values.next().transpose()?.unwrap_or_else(|| "dev".into());
        let iss = values
            .next()
            .transpose()?
            .unwrap_or_else(|| "carve-dev".into());
        let steam = values
            .next()
            .transpose()?
            .map(|s| s.parse::<u64>())
            .transpose()?;
        ensure!(values.next().is_none(), "unexpected argument");
        let issuer = Issuer::open_or_create(Path::new(&key))?;
        let ticket = issuer.mint_claims(id, &provider, &name, &kid, &aud, expiry, (&iss, steam))?;
        ticket.save(Path::new(&output))?;
        println!(
            "issuer = {:?}\niss = {iss:?}\nkid = {kid:?}\naudience = {aud:?}\n# account {id} expires {expiry}",
            issuer.public_key()
        );
        return Ok(());
    }
    if command == "wr-verify" || command == "rec-inspect" {
        return carve_lab::wr::run(args, command == "rec-inspect");
    }
    if command == "cook-vis" {
        return carve_lab::visual::cook(args);
    }
    if command == "cook-sim" {
        return carve_lab::cook::cook(args);
    }
    if command == "verify-run" || command == "pair-sim" {
        let paired =
            if command == "pair-sim" {
                Some(args.next().context(
                    "pair-sim <map.cvmap-sim> <map.bsp> <db.sqlite> <run-id> [props.cvp]",
                )?)
            } else {
                None
            };
        let path=args.next().context("verify-run <map.bsp|map.cvmap-sim|--retained|--immutable> <db.sqlite> <run-id> [props.cvp] or <map.bsp> <file.cin> [props.cvp], optionally followed by --csv <new-path>")?;
        let source = args.next().context("missing payload source")?;
        let source = Path::new(&source);
        ensure!(source.is_file(), "missing input source");
        let path = Path::new(&path);
        let mut revision = None;
        let (bytes, expected) = if source.extension().is_some_and(|s| s == "cin") {
            use std::io::Read;
            let mut bytes = Vec::new();
            std::fs::File::open(source)?
                .take(carve_db::MAX_REPLAY as u64 + 1)
                .read_to_end(&mut bytes)?;
            (bytes, None)
        } else {
            let key = args.next().context("missing record ID")?;
            let id = carve_db::RecordId(key.to_str().context("bad ID")?.parse()?);
            if path == Path::new("--immutable") {
                let r = carve_db::Sqlite::immutable_recording(source, id)?;
                revision = Some(r.revision);
                (r.data, Some((r.run, r.splits)))
            } else {
                let db = carve_db::Sqlite::open(source)?;
                let (run, splits, bytes) = db.stored_inputs(id)?;
                if path == Path::new("--retained") {
                    revision = Some(db.run_revision(id)?);
                }
                (bytes, Some((run, splits)))
            }
        };
        let mut csv = None;
        let mut props = None;
        while let Some(arg) = args.next() {
            if arg == "--csv" && paired.is_none() {
                ensure!(csv.is_none(), "duplicate --csv");
                let output = args.next().context("missing --csv path")?;
                ensure!(
                    output != "--csv" && !output.is_empty(),
                    "invalid --csv path"
                );
                csv = Some(output);
            } else {
                ensure!(
                    props.is_none()
                        && revision.is_none()
                        && path.extension().is_none_or(|s| s != "cvmap-sim")
                        && !arg.to_string_lossy().starts_with("--"),
                    "unexpected option"
                );
                props = Some(arg);
            }
        }
        let level = if let Some(data) = revision {
            carve_bsp::collision::cooked::decode(&data)?.0
        } else if path.extension().is_some_and(|s| s == "cvmap-sim") {
            carve_bsp::collision::cooked::open(path)?.0
        } else {
            let mut bsp = carve_bsp::Bsp::open(path)?;
            let hulls = if let Some(source) = props {
                carve_bsp::collision::read_hulls(bsp.header(), std::fs::File::open(source)?)?
            } else {
                vec![]
            };
            bsp.level_with_props(hulls)?
        };
        let map = carve_sim::game::Map::compile(level)?;
        let mut applied = None;
        let v = if let Some(path) = paired {
            let (level, info) = carve_bsp::collision::cooked::open(Path::new(&path))?;
            let cooked = carve_sim::game::Map::compile(level)?;
            let v = carve_plugins::cin::verify_pair(&map, &cooked, &bytes)?;
            println!(
                "paired={} profiles=recorded+portable canonical_sha256={}",
                v.applied,
                carve_db::blob::hex(info.sha256)
            );
            v
        } else if csv.is_some() {
            let (v, commands) = carve_plugins::cin::applied_commands(&map, &bytes)?;
            applied = Some(commands);
            v
        } else {
            carve_plugins::cin::verify(&map, &bytes)?
        };
        if let Some((run, splits)) = expected {
            ensure!(
                v.run == run && v.splits == splits,
                "capture differs from database record"
            );
        }
        if let Some((path, commands)) = csv.zip(applied) {
            export_inputs(Path::new(&path), &bytes, &v, &commands)?;
        }
        println!(
            "profile={} input telemetry {}",
            v.manifest.sim_version.name(),
            v.signals
        );
        println!(
            "verified {:?} {} {:?} commands={} ticks={} ns={} finish_speed_centi={:?} splits={} checkpoints={} bytes={}",
            v.manifest.physics.arithmetic,
            v.manifest.physics.rate.label(),
            v.run.board.style,
            v.applied,
            v.run.ticks,
            v.run.elapsed_ns,
            v.run.finish_speed,
            v.splits.len(),
            v.checkpoints,
            bytes.len()
        );
        return Ok(());
    }
    if let Some(action @ ("inspect-incident" | "gc-blobs")) = command.to_str() {
        return carve_lab::archive::run(action, args);
    }
    if command == "import-zones-bulk" {
        let maps = args
            .next()
            .context("import-zones-bulk <maps> <pinned-source-root> [db.sqlite]")?;
        let root = args.next().context("missing source root")?;
        let db = args.next();
        ensure!(args.next().is_none(), "unexpected option");
        return carve_lab::zones::bulk(
            Path::new(&maps),
            Path::new(&root),
            db.as_deref().map(Path::new),
        );
    }
    if command == "import-zones" {
        let path = args.next().context(
            "import-zones <map.bsp> <export.csv|course.zones|map.json> [db.sqlite [--replace]]",
        )?;
        let zones = args.next().context("missing zone file")?;
        let db = args.next();
        let flag = args.next();
        ensure!(
            flag.as_ref().is_none_or(|x| x == "--replace") && args.next().is_none(),
            "unexpected option"
        );
        return carve_lab::zones::import(
            Path::new(&path),
            Path::new(&zones),
            db.as_deref().map(Path::new),
            flag.is_some(),
        );
    }
    if command == "import-props" {
        let path = args
            .next()
            .context("import-props <map.bsp> <new.cvp> [install]")?;
        let out = args.next().context("missing output")?;
        return carve_lab::import::import(
            Path::new(&path),
            Path::new(&out),
            args.next().as_deref().map(Path::new),
        );
    }
    if command == "sweep" {
        return carve_lab::sweep::sweep(Path::new(&args.next().context("sweep <maps>")?));
    }
    if command == "demo-csv" {
        return csv(Path::new(&args.next().context("missing path")?));
    }
    if command == "demo-verify" {
        let usage = "demo-verify [--jump-align auto|on|off] [--contact-offset auto|on|off] <maps> <demo>...";
        let mut inputs = Vec::new();
        let mut rules = carve_lab::verify::DemoRules::default();
        while let Some(arg) = args.next() {
            if let Some(flag @ ("--jump-align" | "--contact-offset")) = arg.to_str() {
                rules.set(flag, &args.next().context(usage)?)?;
            } else {
                inputs.push(arg);
            }
        }
        let (dir, paths) = inputs.split_first().context(usage)?;
        let mut failures = 0;
        let mut seen = 0;
        for path in paths {
            let d = Demo::open(path)?;
            let mut file = if std::env::var_os("CARVE_TRACE_DEMO").is_some() {
                let out = Path::new("artifacts/bench");
                std::fs::create_dir_all(out)?;
                Some(std::io::BufWriter::new(std::fs::File::create(
                    out.join(format!("{}-errors.csv", d.map)),
                )?))
            } else {
                None
            };
            let csv = file.as_mut().map(|w| w as &mut dyn std::io::Write);
            failures += usize::from(!carve_lab::verify::verify(&d, Path::new(dir), rules, csv)?);
            seen += 1;
        }
        ensure!(
            seen > 0 && failures == 0,
            "{failures}/{seen} demos missed a target"
        );
        return Ok(());
    }
    if command == "demo-info" {
        let mut failed = 0;
        for name in args {
            if let Err(e) = info(Path::new(&name)) {
                eprintln!("{e:#}");
                failed += 1;
            }
        }
        ensure!(failed == 0, "{failed} demos failed");
    } else {
        bail!("unknown command");
    }
    Ok(())
}

fn info(path: &Path) -> Result<()> {
    let d = Demo::open(path)?;
    println!(
        "{} dt={} ticks={} frames={} player={} view={} schema={}/{} baselines={} commands={} packets={} states={} signons={}",
        d.map,
        d.interval,
        d.ticks,
        d.frames,
        d.entity,
        d.view_entity,
        d.table_count,
        d.class_count,
        d.baseline_count,
        d.commands.len(),
        d.packets.len(),
        d.packets.iter().filter(|p| p.player.is_some()).count(),
        d.signons
    );
    println!("server dedicated {:?}", d.dedicated);
    println!("signon sv_enablebunnyhopping {:?}", d.signon_bunnyhopping);
    println!("presets {:?}\nmessages {:?}", d.cvars, d.message_counts);
    if let Some(packet) = d.packets.iter().find(|p| p.player.is_some()) {
        println!("first {packet:?}");
    }
    Ok(())
}

fn csv(path: &Path) -> Result<()> {
    use std::io::{BufWriter, Write};
    let d = Demo::open(path)?;
    let mut out = BufWriter::new(std::io::stdout().lock());
    writeln!(
        out,
        "tick,incoming,outgoing,server,parent,base,x,y,z,vx,vy,vz,bx,by,bz,flags,ground,mode,life,ducked,ducking,duck_ms,eye,gravity,maxspeed,stamina,water,modifier,viewx,viewy,viewz,pitch,yaw,weapon"
    )?;
    for p in d.packets {
        let Some(s) = p.player else {
            continue;
        };
        write!(
            out,
            "{},{},{},{},{},{}",
            p.tick,
            p.incoming,
            p.outgoing,
            p.server_tick.unwrap_or(0),
            p.parent_tick.unwrap_or(0),
            s.tick_base
        )?;
        for v in [s.origin, s.velocity, s.base_velocity] {
            write!(out, ",{},{},{}", v.x, v.y, v.z)?;
        }
        write!(
            out,
            ",{},{},{},{},{},{},{},{},{},{},{},{},{}",
            s.flags,
            s.ground,
            s.move_type,
            s.life_state,
            u8::from(s.ducked),
            u8::from(s.ducking),
            s.duck_ms,
            s.eye_height,
            s.gravity,
            s.max_speed,
            s.stamina,
            s.water_level,
            s.velocity_modifier
        )?;
        writeln!(
            out,
            ",{},{},{},{},{},{}",
            p.view.x,
            p.view.y,
            p.view.z,
            p.angles.x,
            p.angles.y,
            s.weapon.label()
        )?;
    }
    out.flush()?;
    Ok(())
}
