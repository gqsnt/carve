//! Generate the proof with a local authority, then use the real verifier CLI.
use anyhow::{Context, Result, ensure};
use carve_db::{RecordId, Sqlite, Storage, Zone, ZoneKind, blob::hex};
use carve_server::{Arena, Local, Server};
use carve_sim::{Bounds, Physics, UserCmd, Vec3, buttons, game::Pose};
use sha2::{Digest, Sha256};
use std::{fs, path::PathBuf, process::Command};

struct Fixture(PathBuf);
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn verify_run_csv_only_exports_validated_applied_input() -> Result<()> {
    let dir = Fixture(
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../scratch")
            .join(format!(
                "csv-{}-{}",
                std::process::id(),
                std::time::UNIX_EPOCH.elapsed()?.as_nanos()
            )),
    );
    fs::create_dir_all(&dir.0)?;
    let bsp = dir.0.join("bhop_csv.bsp");
    fs::write(&bsp, carve_assets::test_support::floor())?;
    let file = dir.0.join("test.db");
    let mut db = Sqlite::open(&file)?;
    let arena = Arena::open(&bsp, None)?;
    let id = db.map(&arena.name, arena.identity.directory)?;
    let zone = |x, kind| Zone {
        kind,
        number: 0,
        track: 0,
        branch: 0,
        brush: 0,
        meta: Default::default(),
        speed_limit: 350.,
        spawn: (kind == ZoneKind::Start).then_some(Pose {
            position: Vec3::Z,
            ..Default::default()
        }),
        bounds: Bounds::point(Vec3::new(x, 0., 32.)).expand(Vec3::new(12., 60., 50.)),
    };
    db.replace_zones(
        id,
        &[zone(0., ZoneKind::Start), zone(205., ZoneKind::Finish)],
    )?;
    let server = Server::new(arena.clone(), Physics::BHOP, Box::new(db))?;
    let compat = arena.compatibility(server.host.courses());
    for fact in [
        "map_compat",
        "collision=loaded",
        "tracks=1 stages=0 bonuses=0",
        "missing_destinations=0",
        "missing_landmarks=0",
        "unsupported_triggers=0",
        "unsupported_outputs=0",
        "warning=false",
    ] {
        assert!(compat.contains(fact), "{compat}");
    }
    let mut local = Local::new(server, "CSV")?;
    for tick in 0..140 {
        let cmd = UserCmd {
            yaw: match tick {
                42 => 359.,
                43 => 1.,
                _ => 0.,
            },
            pitch: if tick == 43 { 9. } else { 0. },
            forward: 400.,
            buttons: buttons::FORWARD,
            ..Default::default()
        };
        local.step(cmd, None)?;
    }
    local.server.flush_records()?;
    drop(local);
    let db = Sqlite::open(&file)?;
    let (_, _, data) = db.stored_inputs(RecordId(1))?;
    drop(db);
    let (v, inputs) = carve_plugins::cin::applied_commands(&arena.map, &data)?;
    let lab = || Command::new(env!("CARGO_BIN_EXE_carve-lab"));
    let csv = dir.0.join("commands.csv");
    let stored = || {
        let mut cmd = lab();
        cmd.args(["verify-run", "--immutable"])
            .arg(&file)
            .args(["1", "--csv"]);
        cmd
    };
    let output = stored().arg(&csv).output()?;
    ensure!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let text = fs::read_to_string(&csv)?;
    let mut lines = text.lines();
    for (key, value) in [
        ("sim_version", v.manifest.sim_version.name().to_owned()),
        ("course_sha256", hex(v.manifest.course_sha256)),
        ("rules_sha256", hex(v.run.board.rules)),
        ("proof_sha256", hex(Sha256::digest(&data).into())),
    ] {
        assert_eq!(
            lines.next().context("missing metadata")?,
            format!("# {key}={value}")
        );
    }
    assert_eq!(
        lines.next(),
        Some("tick,yaw,pitch,yaw_delta,forward,side,up,buttons")
    );
    assert_eq!(inputs.len(), v.applied as usize);
    assert!(inputs.len() > v.run.ticks as usize);
    let mut wrapped = false;
    for (i, c) in inputs.iter().enumerate() {
        let row = lines
            .next()
            .context("truncated CSV")?
            .split(',')
            .collect::<Vec<_>>();
        assert_eq!(row.len(), 8);
        assert_eq!(row[0].parse::<usize>()?, i);
        for (index, value) in [
            (1, c.yaw),
            (2, c.pitch),
            (4, c.forward),
            (5, c.side),
            (6, c.up),
        ] {
            assert_eq!(row[index].parse::<f32>()?.to_bits(), value.to_bits());
        }
        let delta = row[3].parse::<f32>()?;
        assert!((-180.0..180.).contains(&delta));
        if i == 0 {
            assert_eq!(delta, 0.)
        }
        if c.pitch == 9. {
            assert_eq!(delta, 2.);
            wrapped = true;
        }
        assert_eq!(row[7].parse::<u32>()?, c.buttons);
    }
    assert!(wrapped && lines.next().is_none());
    let cin = dir.0.join("record.cin");
    let copy = dir.0.join("standalone.csv");
    fs::write(&cin, &data)?;
    let direct = |path: &std::path::Path| {
        lab()
            .arg("verify-run")
            .arg(&bsp)
            .arg(&cin)
            .arg("--csv")
            .arg(path)
            .output()
    };
    assert!(direct(&copy)?.status.success());
    assert_eq!(fs::read_to_string(&copy)?, text);
    assert!(!stored().arg(&csv).output()?.status.success());
    assert!(!stored().output()?.status.success());
    let fail = dir.0.join("bad.csv");
    assert!(
        !stored()
            .arg(&fail)
            .arg("--csv")
            .arg(&copy)
            .output()?
            .status
            .success()
    );
    fs::write(&cin, &data[..data.len() / 2])?;
    assert!(!direct(&fail)?.status.success());
    assert!(!fail.exists());
    assert_eq!(fs::read_to_string(&csv)?, text);
    Ok(())
}
