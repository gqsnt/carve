//! Mode-specific commands. The simulator owns shared map physics so a
//! predicted command observes the same timed blocks as an authoritative one.
use super::*;
use carve_sim::Style;

fn change_style(s: &mut Services<'_>, r: &mut Runner, name: &str) -> Result<()> {
    let style = Style::parse(name).context("unknown style, use !styles")?;
    let previous = r.player.style;
    r.player.style = style;
    if let Err(e) = r.restart(s, r.track) {
        r.player.style = previous;
        return Err(e);
    }
    r.ranks(s)?;
    r.notice(format_args!("Style {} • run reset", style.label()));
    Ok(())
}

pub(super) struct Navigation;
impl Plugin for Navigation {
    fn commands(&self) -> &'static [&'static str] {
        &[
            "r", "restart", "m", "main", "b", "bonus", "bonuses", "style", "styles", "s", "stage",
            "knife", "glock", "usp", "scout", "drop", "slot1", "slot2", "slot3", "lastinv",
        ]
    }
    fn on_move(
        &mut self,
        s: &mut Services<'_>,
        r: &mut Runner,
        m: &Movement,
        _: &mut Events,
    ) -> Result<()> {
        if !s.setup().features.zones && !r.watching() {
            r.timer.observe_untimed(s.setup().mode, &r.player, m);
        }
        Ok(())
    }
    fn on_command(&mut self, s: &mut Services<'_>, r: &mut Runner, cmd: Command<'_>) -> Result<()> {
        if let Some(tool) = carve_sim::Equip::parse(cmd.name) {
            ensure!(cmd.args.is_empty(), "Unexpected weapon arguments");
            ensure!(!r.watching(), "Leave spectate to equip a weapon");
            r.selection = Some(tool);
            return Ok(());
        }
        match cmd.name {
            "bonuses" => {
                let courses = &s.courses().tracks;
                let count = courses.len().saturating_sub(1);
                ensure!(count > 0, "No bonus routes on this map");
                let page: usize = if cmd.args.is_empty() {
                    1
                } else {
                    cmd.args.parse().context("!bonuses [page]")?
                };
                let pages = count.div_ceil(4);
                ensure!((1..=pages).contains(&page), "Use !bonuses 1 to {pages}");
                for t in courses.iter().skip(1 + (page - 1) * 4).take(4) {
                    let route = t.name.as_deref().unwrap_or("bonus");
                    let timing = if t.complete { "Timed" } else { "Practice" };
                    r.notice(format_args!(
                        "!b {}  •  {route}  •  {timing}  •  {page}/{pages}",
                        t.track
                    ));
                }
            }
            "r" | "restart" | "m" | "main" | "b" | "bonus" => {
                let track = match cmd.name {
                    "m" | "main" => 0,
                    "b" | "bonus" if cmd.args.is_empty() => s
                        .courses()
                        .tracks
                        .iter()
                        .find(|t| {
                            t.track > 0
                                && t.zones.iter().any(|z| z.kind == carve_db::ZoneKind::Start)
                        })
                        .map(|t| t.track)
                        .context("no bonus start defined")?,
                    "b" | "bonus" => s.courses().bonus_id(cmd.args)?,
                    _ => r.track,
                };
                let previous = r.board;
                if matches!(cmd.name, "r" | "restart") {
                    let drill = r.repeat;
                    r.restart(s, track)?;
                    if let Some(repeat) = drill.filter(|_| r.board.stage > 0) {
                        r.repeat = Some(practice::Repeat::fresh(repeat.drill));
                    }
                } else {
                    r.start(s, track, 0, 0)?;
                }
                // Results update the active board. Re-query only when
                // changing boards, or on an explicit record lookup.
                if previous != r.board {
                    r.ranks(s)?;
                }
                // Restart is acknowledged by the authoritative reset, timer
                // and start card. Repeating it should not fill the chat log.
                if matches!(cmd.name, "r" | "restart") {
                    return Ok(());
                }
                let style = r.player.style.label();
                if r.board.stage != 0 {
                    let stage = r.board.stage;
                    r.notice(format_args!("Stage {stage} • {style}"));
                } else if track == 0 {
                    r.notice(format_args!("Main • {style}"));
                } else {
                    if let Some(name) = s.course(track)?.name.as_deref() {
                        r.notice(format_args!("Bonus {track} • {name} • {style}"));
                    } else {
                        r.notice(format_args!("Bonus {track} • {style}"));
                    }
                }
            }
            "stage" | "s" => {
                let mut words = cmd.args.split_ascii_whitespace();
                let (n, branch) = words
                    .next()
                    .map(courses::gate_id)
                    .transpose()
                    .context("!stage [number] [practice]")?
                    .unwrap_or((r.timer.stage, r.branch));
                let practice = match words.next() {
                    None => false,
                    Some("practice" | "p") => true,
                    _ => bail!("!stage [number] [practice]"),
                };
                ensure!(
                    n > 0 && words.next().is_none(),
                    "!stage [number] [practice]"
                );
                if practice || s.setup().mode != Mode::Surf || s.course(r.track)?.stages == 0 {
                    return practice::stage(s, r, n, branch);
                }
                let previous = r.board;
                r.start(s, r.track, n, branch)?;
                if previous != r.board {
                    r.ranks(s)?;
                }
                r.notice(format_args!("Stage {n}  •  !r to retry  •  !m for main"));
            }
            "style" | "styles" => {
                if cmd.args.is_empty() {
                    r.notice(format_args!(
                        "!style normal / scroll / sw / hsw / w-only / low-grav"
                    ));
                } else {
                    change_style(s, r, &cmd.args.to_ascii_lowercase())?;
                }
            }
            _ => bail!("unknown course command"),
        }
        Ok(())
    }
}

pub(super) struct Surf;
impl Plugin for Surf {
    fn commands(&self) -> &'static [&'static str] {
        &["wrs", "wrb"]
    }
    fn on_command(&mut self, s: &mut Services<'_>, r: &mut Runner, cmd: Command<'_>) -> Result<()> {
        ensure!(s.setup().features.zones, "Timing disabled");
        let (board, kind, n) = if cmd.name == "wrs" {
            let n = if cmd.args.is_empty() {
                r.timer.stage
            } else {
                cmd.args.parse()?
            };
            ensure!(
                r.timer.stages > 1 && (1..=r.timer.stages).contains(&n),
                "No such stage"
            );
            (
                Board {
                    stage: n,
                    rules: s
                        .course(r.track)?
                        .board_rules(s.setup().mode, n, r.board.style),
                    ..r.board
                },
                "Stage",
                n,
            )
        } else {
            let n = if cmd.args.is_empty() {
                if r.track == 0 {
                    s.courses().tracks.get(1).context("No bonuses")?.track
                } else {
                    r.track
                }
            } else {
                s.courses().bonus_id(cmd.args)?
            };
            ensure!(n > 0, "Use !wr for main");
            let t = s.course(n)?;
            (
                Board {
                    track: n,
                    stage: 0,
                    rules: t.board_rules(s.setup().mode, 0, r.board.style),
                    ..r.board
                },
                "Bonus",
                n,
            )
        };
        if let Some(record) = s.db().best(board, None)? {
            r.notice(format_args!(
                "{kind} {n} WR  •  {}  •  {}",
                Time(record.run.elapsed_ns),
                record.name
            ));
        } else {
            r.notice(format_args!("{kind} {n}  •  No WR yet"));
        }
        Ok(())
    }
}

pub(super) struct Bhop;
impl Plugin for Bhop {
    fn commands(&self) -> &'static [&'static str] {
        // !n remains the established noclip shortcut.
        &[
            "normal",
            "nm",
            "auto",
            "sw",
            "side",
            "sideways",
            "w",
            "wonly",
            "scroll",
            "scr",
            "legit",
            "le",
            "hsw",
            "halfside",
            "halfsideways",
            "lg",
            "lowgrav",
            "lowgravity",
        ]
    }
    fn on_command(&mut self, s: &mut Services<'_>, r: &mut Runner, cmd: Command<'_>) -> Result<()> {
        ensure!(cmd.args.is_empty(), "use !styles for style help");
        change_style(s, r, cmd.name)
    }
}
