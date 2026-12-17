//! Votes contain catalog indices only. The server owns loading and switching.
use super::*;

pub(super) const EXTENSION: std::time::Duration = std::time::Duration::from_secs(300);
pub(super) struct Maps;

fn page<'a>(args: &'a str, default: &'a str) -> (&'a str, usize) {
    let (a, b) = args.rsplit_once(' ').unwrap_or((default, args));
    if let Ok(n) = b.parse::<u16>() {
        return (a, usize::from(n.saturating_sub(1)));
    }
    (args, 0)
}

fn list(s: &Services<'_>, r: &mut Runner, args: &str) -> Result<()> {
    let (query, page) = page(args, "");
    let pattern = query.to_ascii_lowercase();
    let mut names = s
        .setup()
        .rotation
        .iter()
        .filter(|n| pattern.is_empty() || n.to_ascii_lowercase().contains(&pattern));
    let total = names.clone().count();
    ensure!(total > 0, "No matching maps");
    let offset = page * 4;
    ensure!(offset < total, "Only {} pages", total.div_ceil(4));
    let mut message = Notice::default();
    let _ = write!(message, "Maps {}/{}  ", page + 1, total.div_ceil(4));
    for (i, name) in names.by_ref().skip(offset).take(4).enumerate() {
        let _ = write!(message, "{}{}", if i == 0 { "" } else { "  •  " }, name);
    }
    r.notice(format_args!("{}", message.text));
    Ok(())
}

impl Plugin for Maps {
    fn commands(&self) -> &'static [&'static str] {
        &["maps", "maplist", "mapinfo", "hide"]
    }
    fn on_command(&mut self, s: &mut Services<'_>, r: &mut Runner, cmd: Command<'_>) -> Result<()> {
        match cmd.name {
            "maps" | "maplist" => list(s, r, cmd.args)?,
            "hide" => {
                let hide = match cmd.args {
                    "" => !r.hidden,
                    "1" | "on" => true,
                    "0" | "off" => false,
                    _ => bail!("!hide [on/off]"),
                };
                r.hidden = hide;
                r.notice(format_args!(
                    "Other runners {}",
                    if hide { "hidden" } else { "visible" }
                ));
            }
            "mapinfo" => {
                let course = s.course(r.track)?;
                let timing = if !s.setup().features.zones || !course.complete {
                    "practice"
                } else if course.stages == 0 {
                    "linear"
                } else {
                    "staged"
                };
                let bonuses = s.courses().tracks.len().saturating_sub(1);
                r.notice(format_args!(
                    "{}  •  {}  {} Hz  •  {}  •  {} stage{}  •  {} bonus{}  •  air {:.0}",
                    s.name(),
                    s.setup().mode.label(),
                    s.physics().rate.label(),
                    timing,
                    course.stages + 1,
                    if course.stages == 0 { "" } else { "s" },
                    bonuses,
                    if bonuses == 1 { "" } else { "es" },
                    s.physics().air_accel
                ));
            }
            _ => bail!("unknown map command"),
        }
        Ok(())
    }
}

struct Ballot {
    id: PlayerId,
    nomination: Option<usize>,
    ready: bool,
    extend: bool,
}

#[derive(Default)]
pub(super) struct Vote {
    voters: Vec<Ballot>,
    generation: u32,
}

fn choose(s: &Services<'_>, args: &str) -> Result<usize> {
    ensure!(!args.is_empty(), "!nominate <map or unique substring>");
    let maps = &s.setup().rotation;
    let query = args
        .strip_suffix(".bsp")
        .unwrap_or(args)
        .to_ascii_lowercase();
    ensure!(!query.is_empty(), "enter a map");
    if let Some(i) = maps.iter().position(|v| v.eq_ignore_ascii_case(&query)) {
        return Ok(i);
    }
    let mut matches = maps
        .iter()
        .enumerate()
        .filter(|(_, name)| name.to_ascii_lowercase().contains(&query));
    let (chosen, _) = matches.next().context("Map outside rotation. Try !maps")?;
    ensure!(matches.next().is_none(), "Ambiguous. Try !maps {query}");
    Ok(chosen)
}

impl Vote {
    fn winner(&self, s: &Services<'_>) -> Option<usize> {
        let maps = &s.setup().rotation;
        let start = maps
            .iter()
            .position(|n| n.eq_ignore_ascii_case(s.name()))
            .map_or(0, |i| i + 1);
        // Prefer the next level in cycle order when nominations tie.
        let mut order = (0..maps.len()).map(|i| (start + i) % maps.len());
        let next = order.find(|&i| !maps[i].eq_ignore_ascii_case(s.name()))?;
        // At most one candidate per active player, regardless of library size.
        self.voters
            .iter()
            .filter_map(|v| v.nomination)
            .min_by_key(|&i| {
                let count = self
                    .voters
                    .iter()
                    .filter(|v| v.nomination == Some(i))
                    .count();
                (
                    std::cmp::Reverse(count),
                    (i + maps.len() - start) % maps.len(),
                )
            })
            .or(Some(next))
    }
}

impl Plugin for Vote {
    fn commands(&self) -> &'static [&'static str] {
        &["rtv", "rockthevote", "nominate", "nom", "nextmap", "extend"]
    }

    fn on_join(&mut self, _: &mut Services<'_>, r: &mut Runner) {
        self.voters.push(Ballot {
            id: r.id,
            nomination: None,
            ready: false,
            extend: false,
        });
    }

    fn on_leave(&mut self, _: &mut Services<'_>, r: &Runner) {
        self.voters.retain(|v| v.id != r.id);
    }

    fn on_command(&mut self, s: &mut Services<'_>, r: &mut Runner, cmd: Command<'_>) -> Result<()> {
        ensure!(
            s.shared.control == Control::Vote,
            "Voting is closed in this world"
        );
        if self.generation != s.shared.ballot_generation {
            self.generation = s.shared.ballot_generation;
            for v in &mut self.voters {
                v.nomination = None;
                v.ready = false;
                v.extend = false;
            }
        }
        ensure!(s.shared.change.is_none(), "Map change already pending");
        if matches!(cmd.name, "extend" | "rtv" | "rockthevote") {
            ensure!(
                s.shared.extension_ticks == 0,
                "Channel extended, voting reopens in {}s",
                (s.shared.extension_ticks as f32 * s.physics().rate.dt()).ceil()
            );
        }
        let winner = self.winner(s).context("No other maps in rotation")?;
        let voter = self
            .voters
            .iter_mut()
            .find(|v| v.id == r.id)
            .context("No voting slot")?;
        let mut note = Notice::default();
        match cmd.name {
            "nextmap" => {
                r.notify(
                    NoticeTone::MapChange,
                    format_args!("Next map  •  {}", s.setup().rotation[winner]),
                );
                return Ok(());
            }
            "nominate" | "nom" => {
                let i = choose(s, cmd.args)?;
                let map = &s.setup().rotation[i];
                ensure!(!map.eq_ignore_ascii_case(s.name()), "Already on {map}");
                voter.nomination = Some(i);
                write!(note, "{} nominated {map}", r.name)?;
            }
            "extend" => {
                ensure!(cmd.args.is_empty(), "Use !extend");
                voter.ready = false;
                voter.extend = true;
                let votes = self.voters.iter().filter(|v| v.extend).count();
                let needed = (self.voters.len() * 3).div_ceil(5);
                if votes >= needed {
                    s.shared.extension_ticks = s.physics().rate.ticks(EXTENSION.as_secs_f32());
                    s.shared.extension_pending = true;
                    for v in &mut self.voters {
                        v.extend = false;
                        v.ready = false;
                    }
                    write!(note, "Channel extended by 5 min  •  {votes}/{needed}")?;
                } else {
                    write!(note, "{} voted to extend  •  {votes}/{needed}", r.name)?;
                }
            }
            "rtv" | "rockthevote" => {
                voter.extend = false;
                voter.ready = true;
                let votes = self.voters.iter().filter(|v| v.ready).count();
                let needed = (self.voters.len() * 3).div_ceil(5);
                let name = &s.setup().rotation[winner];
                if votes >= needed {
                    write!(note, "RTV passed  {votes}/{needed}  •  Changing to {name}")?;
                    s.shared.change = Some(winner);
                    for v in &mut self.voters {
                        v.ready = false;
                    }
                } else {
                    write!(
                        note,
                        "{} wants to change map  •  RTV {votes}/{needed}",
                        r.name
                    )?;
                }
            }
            _ => bail!("unknown vote command"),
        }
        let tone = if s.shared.change.is_some() {
            NoticeTone::MapChange
        } else {
            NoticeTone::Vote
        };
        r.notify(tone, format_args!("{}", note.text));
        s.announce(
            crate::Topic::Events,
            tone,
            Some(r.id),
            format_args!("{}", note.text),
        );
        Ok(())
    }
}
