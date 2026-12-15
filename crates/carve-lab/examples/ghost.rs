//! Measure ghost size and error on measured local packet states. These
//! samples include repeated packets and gaps. They are not synthetic ticks.
use anyhow::{Context, Result, ensure};
use carve_lab::demo::Demo;
use carve_plugins::ghost::{Frame, Ghost, Recorder};
use carve_sim::{TickRate, buttons};

fn main() -> Result<()> {
    for path in std::env::args_os().skip(1) {
        let d = Demo::open(path)?;
        let rate = TickRate::ALL
            .into_iter()
            .find(|r| r.dt() == d.interval)
            .context("unknown tickrate")?;
        let mut r = Recorder::new(rate);
        let mut last = None;
        let mut frames = vec![];
        for packet in &d.packets {
            let Some(state) = packet.player else { continue };
            let Some(cmd) = d
                .commands
                .binary_search_by_key(&packet.outgoing, |c| c.number)
                .ok()
                .map(|i| d.commands[i].input)
            else {
                continue;
            };
            let f = Frame {
                position: state.origin,
                pitch: cmd.pitch,
                yaw: cmd.yaw,
                buttons: cmd.buttons & buttons::ALL,
                ducked: state.ducked,
                teleport: last.is_none_or(|p| state.origin.distance(p) > 128.),
            };
            last = Some(f.position);
            ensure!(r.push(f), "ghost capacity or range error");
            frames.push(f);
        }
        let bytes = r.seal().context("missing frames")?;
        let mut g = Ghost::open(bytes.to_vec())?;
        let mut worst = 0_f32;
        for (i, f) in frames.iter().enumerate() {
            let decoded = g.frame(i as u32).context("missing ghost frame")?;
            ensure!(
                f.buttons == decoded.buttons
                    && f.teleport == decoded.teleport
                    && f.ducked == decoded.ducked
            );
            worst = worst.max((f.position - decoded.position).abs().max_element());
        }
        ensure!(worst <= 1. / 128.);
        println!(
            "{} {:.7}s measured={} bytes={} bytes/frame={:.3} max_axis_error={worst:.7}",
            d.map,
            d.interval,
            frames.len(),
            bytes.len(),
            bytes.len() as f64 / frames.len() as f64
        );
    }
    Ok(())
}
