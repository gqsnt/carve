//! Exercise the full server roster on private loopback. A separate GPU
//! client joins the last slot and captures the real two-page scoreboard.
use anyhow::{Context, Result, ensure};
use carve_db::Sqlite;
use carve_net::{Remote, Text};
use carve_server::DEFAULT_CAPACITY;
use carve_server::{Arena, Server, ServerRuntime};
use carve_sim::{Physics, UserCmd, buttons};
use std::{
    path::PathBuf,
    process::Command,
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};

const NAMES: [&str; DEFAULT_CAPACITY - 1] = [
    "Keel",
    "Mesa",
    "Beacon",
    "Cairn",
    "Switchback",
    "Violet",
    "Ember",
    "Thé vert",
    "Run the long way around the mountain",
    "Luna",
    "Comet",
    "Pine",
    "Mica",
    "Orchid",
    "Aero",
    "Sandstone",
    "Breeze",
    "Pogo",
    "Stepstone",
    "Sorrel",
    "Chicane",
    "Glissade",
    "Volcano",
    "Firn",
    "Sierra",
    "Fern",
    "Glaze",
    "Nimbus",
    "Spruce",
    "Zigzag",
    "Cirrus",
];

fn capture(
    addr: std::net::SocketAddr,
    maps: &std::path::Path,
    tag: &str,
    size: &str,
    n: usize,
) -> Result<()> {
    let exe = std::env::current_exe()?;
    let client = exe
        .parent()
        .and_then(|p| p.parent())
        .context("run with Cargo")?
        .join(format!("carve-client{}", std::env::consts::EXE_SUFFIX));
    let frame = format!("artifacts/renders/sessions/{tag}.png");
    let result = Command::new(client)
        .args(["--no-config", "--no-cfg", "--shaded", "--maps"])
        .arg(maps)
        .args([
            "--connect",
            &addr.to_string(),
            "--name",
            "Edge",
            "--drive",
            "--panel",
            "scores",
            "--size",
            size,
            "--settle",
            "1.28",
            "--render",
            &frame,
        ])
        .output()
        .context("build carve-client first in the same profile")?;
    let log = String::from_utf8_lossy(&result.stdout);
    println!(
        "{frame}  {}",
        log.lines()
            .find(|line| line.starts_with("scoreboard"))
            .unwrap_or("missing scoreboard")
    );
    ensure!(
        result.status.success()
            && log.contains(&format!("scoreboard  {n} players  {n} pings"))
            && log.contains("validation errors 0")
            && log.contains("invalid: 0"),
        "{log}\n{}",
        String::from_utf8_lossy(&result.stderr)
    );
    Ok(())
}

fn main() -> Result<()> {
    let path = PathBuf::from(
        std::env::args_os()
            .nth(1)
            .context("bhop_lego2.bsp required")?,
    );
    let maps = path.parent().context("missing maps directory")?;
    let arena = Arena::open(&path, None)?;
    let server = Server::new(arena.clone(), Physics::BHOP, Box::new(Sqlite::memory()?))?;
    let mut service = ServerRuntime::named(server, "127.0.0.1:0".parse()?, "Carve • Bhop")?;
    let addr = service.local_addr()?;
    let trust = carve_net::HubTrust::Pinned(vec![service.public_key()]);
    let (tx, rx) = mpsc::channel();
    thread::scope(|scope| -> Result<()> {
        let host = scope.spawn(|| service.serve(Some(Duration::from_secs(30)), Some(rx)));
        let mut players = vec![];
        for name in NAMES {
            thread::sleep(Duration::from_millis(125));
            players.push(Remote::connect(
                addr,
                name,
                arena.identity,
                &arena.map,
                &trust,
            )?);
        }
        let frames = scope.spawn(|| -> Result<()> {
            capture(addr, maps, "standings", "1280x720", DEFAULT_CAPACITY)?;
            capture(addr, maps, "standings-small", "640x360", DEFAULT_CAPACITY)
        });
        let mut next = Instant::now();
        let mut tick = 0;
        while !frames.is_finished() {
            for (i, p) in players.iter_mut().enumerate() {
                p.poll(&arena.map)?;
                let action = match tick {
                    2 => Some(
                        [
                            "!style normal",
                            "!style scroll",
                            "!style sw",
                            "!style hsw",
                            "!style w-only",
                            "!style low-grav",
                        ][i % 6],
                    ),
                    8 if i % 7 == 2 => Some("!noclip"),
                    8 if i % 6 == 0 => Some("!b"),
                    _ => None,
                };
                let cmd = if i % 3 == 1 && tick > i as u32 * 4 {
                    UserCmd {
                        buttons: buttons::JUMP | buttons::FORWARD,
                        forward: 400.,
                        yaw: 195.,
                        ..UserCmd::default()
                    }
                } else {
                    p.view().player.look()
                };
                p.step(&arena.map, cmd, action.and_then(|s| Text::from(s).ok()))?;
            }
            tick += 1;
            next += Physics::BHOP.rate.interval();
            thread::sleep(next.saturating_duration_since(Instant::now()));
        }
        let result = frames.join().ok().context("capture thread panicked")?;
        drop(players);
        tx.send("quit".into())?;
        host.join().ok().context("server panicked")??;
        result
    })?;
    let t = service.traffic();
    println!("{t:?}");
    ensure!(
        t.joined == 33
            && t.scoreboards >= 4
            && t.invalid + t.plugin_errors + t.send_errors + t.io_overflows == 0
    );
    Ok(())
}
