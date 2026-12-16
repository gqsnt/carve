use anyhow::{Context, Result, bail, ensure};
use carve_lab::demo::Demo;
use std::path::Path;

fn main() -> Result<()> {
    let mut args = std::env::args_os().skip(1);
    let command = args.next().context("usage: carve-lab demo-info <path>")?;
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
        let dir = args.next().context("demo-verify <maps> <demo>...")?;
        let mut failures = 0;
        let mut seen = 0;
        for path in args {
            let d = Demo::open(&path)?;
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
            failures += usize::from(!carve_lab::verify::verify(&d, Path::new(&dir), csv)?);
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
        "tick,incoming,outgoing,server,parent,base,x,y,z,vx,vy,vz,bx,by,bz,flags,ground,mode,life,ducked,ducking,duck_ms,eye,gravity,maxspeed,stamina,water,modifier,viewx,viewy,viewz,pitch,yaw"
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
            ",{},{},{},{},{}",
            p.view.x, p.view.y, p.view.z, p.angles.x, p.angles.y
        )?;
    }
    out.flush()?;
    Ok(())
}
