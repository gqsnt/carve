//! Exercise two different real launches using only normal forward inputs.
use anyhow::{Context, Result, ensure};
use carve_db::Sqlite;
use carve_plugins::{Host, Phase};
use carve_sim::{Physics, TickRate, UserCmd, buttons};

mod support;

fn main() -> Result<()> {
    let dir = std::path::PathBuf::from(std::env::args_os().nth(1).context("launches MAPS")?);
    for (name, cmd, yaw, start_tick, boost_tick) in [
        (
            "surf_mwag_reloaded",
            "!b3",
            30.,
            [281, 355, 417],
            [282, 356, 418],
        ),
        ("surf_zoomathon", "!m", 0., [280, 354, 416], [280, 353, 415]),
    ] {
        let (map, directory) = support::level(&dir.join(format!("{name}.bsp")), name)?;
        for (i, rate) in TickRate::ALL.into_iter().enumerate() {
            let cfg = Physics {
                rate,
                ..Physics::SURF
            };
            let mut h = Host::new(&map, cfg, Box::new(Sqlite::memory()?), name, directory, 0)?;
            let mut r = h.join(&map, "runner", false)?;
            h.command(&map, &mut r, cmd)?;
            let mut boosts = 0;
            let mut before = 0.;
            let mut at_exit = 0.;
            let mut after = 0.;
            for tick in 1..=start_tick[i] + 20 {
                let mut input = UserCmd::look(0., yaw);
                if tick > 134 {
                    input.buttons = buttons::FORWARD;
                    input.forward = 400.;
                }
                let old = r.player;
                let step = h.step(&map, &mut r, input)?;
                ensure!(
                    !step.teleported && !step.died && !step.overflow,
                    "{name} {} t{tick} {step:?}",
                    rate.label()
                );
                let expected = if tick < start_tick[i] {
                    Phase::Ready
                } else {
                    Phase::Running
                };
                ensure!(
                    r.phase() == expected,
                    "{name} {} t{tick} expected {expected:?}, got {:?}",
                    rate.label(),
                    r.phase()
                );
                if tick == start_tick[i] {
                    at_exit = r.player.speed();
                }
                if step.impulse_gain > 0. {
                    boosts += 1;
                    ensure!(
                        tick == boost_tick[i],
                        "{name} {} impulse at t{tick}",
                        rate.label()
                    );
                    before = old.speed();
                    after = r.player.speed();
                }
            }
            ensure!(
                boosts == 1 && (259. ..265.).contains(&before),
                "{name} {} {boosts} impulses, speed {before}",
                rate.label()
            );
            if cmd == "!m" {
                ensure!(
                    (2080. ..2150.).contains(&at_exit) && after >= at_exit,
                    "{name} exit {at_exit} boost {after}"
                );
            } else {
                ensure!(
                    (259. ..265.).contains(&at_exit) && (1420. ..1430.).contains(&after),
                    "{name} exit {at_exit} boost {after}"
                );
            }
            println!(
                "{name} {cmd} {} Hz start={} impulse={} approach={before:.3} exit={at_exit:.3} boosted={after:.3} phase={:?}",
                rate.label(),
                start_tick[i],
                boost_tick[i],
                r.phase()
            );
        }
    }
    Ok(())
}
