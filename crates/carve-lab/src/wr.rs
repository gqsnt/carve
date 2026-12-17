//! A POV contains commands. A bot recording is a sequence of observations,
//! with no guarantee that the server stored the complete applied commands.
mod rec;
use anyhow::{Context, Result, bail, ensure};
use std::{
    ffi::OsString,
    path::{Path, PathBuf},
};

const USAGE: &str = "wr-verify <run.dem> (--expected [H:][M:]S.nnnnnnnnn | --diagnose) --maps dir [--seed first_ack --end last_ack --zones course.zones --props file.cvp] [--jump-align auto|on|off] [--strict]";
const REC: &str =
    "rec-inspect <run.rec> [--expected time] [--against other.rec --tickrate Hz --sha256 digest]";

#[derive(Default)]
pub(crate) struct Options {
    pub maps: Option<PathBuf>,
    pub jumps: Option<crate::verify::JumpAlign>,
    pub strict: bool,
    pub seed: Option<u32>,
    pub end: Option<u32>,
    pub zones: Option<PathBuf>,
    pub props: Option<PathBuf>,
    pub expected: Option<u64>,
    against: Option<PathBuf>,
    tickrate: Option<f64>,
    sha256: Option<carve_sim::Hash>,
}

pub fn run(mut args: impl Iterator<Item = OsString>, inspection: bool) -> Result<()> {
    let usage = if inspection { REC } else { USAGE };
    let source = PathBuf::from(args.next().context(usage)?);
    let mut opt = Options::default();
    let mut diagnose = false;
    while let Some(flag) = args.next() {
        if flag == "--strict" && !inspection {
            opt.strict = true;
            continue;
        }
        if flag == "--diagnose" {
            diagnose = true;
            continue;
        }
        let value = args.next().context(usage)?;
        let text = || value.to_str().context("non-UTF8 option value");
        match flag.to_str() {
            Some("--maps") => opt.maps = Some(value.into()),
            Some("--jump-align") if opt.jumps.is_none() => {
                opt.jumps = Some(crate::verify::JumpAlign::parse(&value)?);
            }
            Some("--props") => opt.props = Some(value.into()),
            Some("--zones") => opt.zones = Some(value.into()),
            Some("--against") => opt.against = Some(value.into()),
            Some("--expected") => opt.expected = Some(time_ns(text()?)?),
            Some("--seed") => opt.seed = Some(text()?.parse()?),
            Some("--end") => opt.end = Some(text()?.parse()?),
            Some("--tickrate") => {
                let hz = text()?.parse()?;
                ensure!((10.0..=1024.0).contains(&hz), "invalid tickrate");
                opt.tickrate = Some(hz);
            }
            Some("--sha256") => opt.sha256 = Some(carve_db::blob::parse_hash(text()?)?),
            _ => bail!(usage),
        }
    }
    ensure!(
        !(diagnose && opt.expected.is_some()) && (inspection || diagnose || opt.expected.is_some()),
        usage
    );
    if diagnose {
        println!("DIAGNOSTIC ONLY. No official time asserted.")
    }
    if !inspection
        && source
            .extension()
            .is_some_and(|s| s.eq_ignore_ascii_case("dem"))
    {
        ensure!(
            opt.against.is_none() && opt.tickrate.is_none() && opt.sha256.is_none(),
            "unexpected bot recording option"
        );
        crate::verify::official::verify(&source, &opt)
    } else {
        ensure!(inspection, "use rec-inspect for observations");
        println!("DIAGNOSTIC ONLY. Bot observations cannot certify movement or timing parity.");
        ensure!(
            source
                .extension()
                .is_some_and(|s| s.eq_ignore_ascii_case("rec")),
            usage
        );
        ensure!(
            opt.maps.is_none()
                && opt.jumps.is_none()
                && opt.seed.is_none()
                && opt.end.is_none()
                && opt.zones.is_none()
                && opt.props.is_none(),
            "unexpected POV option"
        );
        rec::verify(&source, &opt)
    }
}

pub(crate) fn read(path: &Path, limit: usize) -> Result<Vec<u8>> {
    use std::io::Read;
    let mut data = Vec::new();
    std::fs::File::open(path)?
        .take(limit as u64 + 1)
        .read_to_end(&mut data)?;
    ensure!(data.len() <= limit, "oversize file");
    Ok(data)
}

fn time_ns(s: &str) -> Result<u64> {
    let (whole, frac) = s.split_once('.').unwrap_or((s, ""));
    let mut seconds = 0;
    for (i, p) in whole.split(':').enumerate() {
        ensure!(
            i < 3 && !p.is_empty() && p.len() <= 6 && p.bytes().all(|c| c.is_ascii_digit()),
            "invalid time"
        );
        let v = p.parse::<u64>()?;
        ensure!(i == 0 || v < 60, "invalid time field");
        seconds = seconds * 60 + v;
    }
    ensure!(
        seconds <= 86400 && frac.len() <= 9 && frac.bytes().all(|b| b.is_ascii_digit()),
        "invalid time or precision"
    );
    let ns = seconds * 1_000_000_000 + format!("{frac:0<9}").parse::<u64>()?;
    ensure!(ns > 0, "zero time");
    Ok(ns)
}
