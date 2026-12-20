//! The shared chat and preview formatter. Store byte ranges at emission so
//! wrapping, filtering and repainting never parse text or build strings.
use super::*;
use crate::chat::{LOCAL_SSJ, SsjTone};
use carve_net::{NoticeTone, Text, chat::Span};
use std::{fmt::Write, time::Duration};

fn tone(n: i32, good: i32, fair: i32) -> SsjTone {
    if n >= good {
        SsjTone::Mint
    } else if n >= fair {
        SsjTone::Amber
    } else {
        SsjTone::Coral
    }
}

fn percent(n: f64, d: f64) -> i32 {
    if d > 0. {
        (100. * n / d).round().clamp(0., 100.) as i32
    } else {
        0
    }
}

pub(crate) fn report(
    cfg: Ssj,
    meta: Option<&WatchMeta>,
    index: Option<u32>,
    speed: f32,
    old: Option<AirTotals>,
) -> Option<Line> {
    let mut text = Text::new();
    if let Some(m) = meta {
        match m.selector {
            Selector::Live(_) => write!(text, "[{}] ", m.holder_name),
            selector => write!(text, "[{selector}] "),
        }
        .ok()?;
    }
    match index {
        Some(n) => write!(text, "J{n}"),
        None => text.write_str("J—"),
    }
    .ok()?;
    let header = text.len();
    let mut colors = [(0, 0, SsjTone::Sub); 16];
    let mut slot = colors.iter_mut();
    let mut token = |args: std::fmt::Arguments<'_>, ink, label: &str| -> Option<()> {
        text.write_str(" · ").ok()?;
        let start = text.len() as u8;
        text.write_fmt(args).ok()?;
        *slot.next()? = (start, text.len() as u8, ink);
        text.write_str(label).ok()
    };
    let speed = speed.round() as i32;
    if cfg.speed {
        token(format_args!("{speed}"), SsjTone::Paper, " u/s")?;
    }
    if let Some(t) = old {
        if cfg.gain {
            let gain = speed.saturating_sub(t.speed.round() as i32);
            let sign = if gain < 0 { "−" } else { "+" };
            token(
                format_args!("{sign}{}", gain.unsigned_abs()),
                tone(gain, 65, 25),
                "",
            )?;
        }
        if cfg.sync {
            let sync = percent(f64::from(t.gaining), f64::from(t.air));
            token(format_args!("{sync}%"), tone(sync, 90, 78), " sync")?;
        }
        if cfg.eff {
            let eff = percent(t.gain, t.cap);
            token(format_args!("{eff}%"), tone(eff, 86, 72), " eff")?;
        }
        if cfg.strafes {
            token(format_args!("{}", t.strafes), SsjTone::Paper, " str")?;
        }
        if cfg.height {
            token(
                format_args!("+{}h", (t.peak - t.z).round() as u32),
                SsjTone::Sub,
                "",
            )?;
        }
        if cfg.ticks {
            token(format_args!("{}t", t.air), SsjTone::Sub, "")?;
        }
    }
    (text.len() > header).then_some(Line {
        text,
        colors,
        span: Span {
            channel: LOCAL_SSJ,
            ..Default::default()
        },
        tone: NoticeTone::Plain,
        life: Duration::from_secs(5),
    })
}
impl Ssj {
    pub(crate) fn preview(self) -> Option<Line> {
        let n = if self.trigger == Trigger::Jump {
            self.jump
        } else {
            6
        };
        report(
            self,
            None,
            Some(u32::from(n)),
            842.,
            (n > 1).then_some(AirTotals {
                speed: 768.,
                z: 0.,
                peak: 56.,
                gain: 88.,
                cap: 100.,
                air: 67,
                gaining: 63,
                strafes: 4,
            }),
        )
    }
}
