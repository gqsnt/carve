//! Compact in-game pickers share one input path with typed commands. They
//! own no tape, board or save state. The local cursor only selects a row.
use super::*;
use carve_net::menu::Kind;
use carve_sim::Style;
use std::fmt::{Arguments, Write};

pub const QUICK: [&str; 9] = ["WR", "PR", "Next", "G1", "G2", "G3", "G4", "G5", "G6"];

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Tool {
    Ssj,
    Ghosts,
    Checkpoints,
    Styles,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ToolAction {
    Trigger(crate::config::Trigger),
    Jump(bool),
    Token(usize),
    Quick(usize),
    Off,
    Inspect(usize),
    Remove(usize),
    Race(usize),
    Watch(usize),
    Save(usize),
    Clear(usize),
    Add,
    Step(bool),
    Select(usize),
    Teleport(usize),
    Delete(usize),
    ClearAll,
}

fn panel(args: Arguments<'_>) -> Result<Intent> {
    let mut line = Text::new();
    line.write_fmt(args).context("Command too long")?;
    Ok(Intent::panel(line))
}

impl Overlay {
    pub fn styles(&self) -> &'static [Style] {
        if self.network || self.current_hub {
            &Style::ALL[..2]
        } else {
            &Style::ALL
        }
    }

    pub fn active_label(&self, label: &str) -> bool {
        self.tools
            .active
            .iter()
            .flatten()
            .any(|b| b.label.eq_ignore_ascii_case(label))
    }

    pub fn active_record(&self, token: u64) -> bool {
        token != 0
            && self
                .tools
                .active
                .iter()
                .flatten()
                .any(|b| b.record_token == token)
    }
}

impl Lobby {
    pub fn tool(&self) -> Option<Tool> {
        if self.page == Page::Ssj {
            return Some(Tool::Ssj);
        }
        if !self.has_session() || self.live.sheet.is_some() {
            return None;
        }
        match self.page {
            Page::Ghosts => Some(Tool::Ghosts),
            Page::Practice | Page::Sheet(Kind::Saves) => Some(Tool::Checkpoints),
            Page::Sheet(Kind::Styles) => Some(Tool::Styles),
            _ => None,
        }
    }

    pub(super) fn tool_go(&mut self, tool: Tool) -> Result<Intent> {
        match tool {
            Tool::Ssj => Ok(Intent::None),
            Tool::Checkpoints => self.tool_action(ToolAction::Teleport(self.selected)),
            Tool::Styles => {
                let style = *self
                    .live
                    .styles()
                    .get(self.selected)
                    .context("Choose a style")?;
                self.act(Action::Style(style))
            }
            Tool::Ghosts => {
                let slot = self
                    .live
                    .tools
                    .active
                    .iter()
                    .enumerate()
                    .filter(|(_, s)| s.is_some())
                    .nth(self.selected)
                    .map(|(i, _)| i)
                    .context("Choose a ghost")?;
                self.tool_action(ToolAction::Inspect(slot))
            }
        }
    }

    pub(super) fn tool_action(&mut self, action: ToolAction) -> Result<Intent> {
        use ToolAction::*;
        self.note = None;
        let t = &self.live.tools;
        match action {
            Trigger(_) | Jump(_) | Token(_) => {
                ensure!(self.tool() == Some(Tool::Ssj), "Open !ssj first");
                self.options.profile.update(|p| {
                    match action {
                        Trigger(trigger) => p.ssj.trigger = trigger,
                        Jump(up) if p.ssj.trigger == crate::config::Trigger::Jump => {
                            p.ssj.jump = p
                                .ssj
                                .jump
                                .saturating_add_signed(if up { 1 } else { -1 })
                                .clamp(1, 20);
                        }
                        Token(i) => p.ssj.toggle(i),
                        _ => {}
                    }
                    Ok(())
                })?;
                Ok(Intent::None)
            }
            Quick(i) => panel(format_args!(
                "!ghost {}",
                QUICK.get(i).context("Unknown target")?
            )),
            Off => panel(format_args!("!ghost off")),
            Inspect(i) | Remove(i) => {
                ensure!(
                    t.active.get(i).is_some_and(Option::is_some),
                    "Empty comparison slot"
                );
                let op = if matches!(action, Inspect(_)) {
                    "inspect"
                } else {
                    "remove"
                };
                panel(format_args!("!ghost {op} {}", i + 1))
            }
            Save(i) | Race(i) | Watch(i) | Clear(i) => {
                let slot = t.saved.get(i).context("Unknown personal slot")?;
                let prefix = if matches!(action, Save(_)) {
                    ensure!(
                        slot.is_none() && t.finish.is_some(),
                        "Choose an empty slot within 30s"
                    );
                    "!ghost save"
                } else {
                    ensure!(slot.is_some(), "Empty personal slot");
                    match action {
                        Watch(_) => "!spec",
                        Clear(_) => "!ghost clear",
                        _ => "!ghost",
                    }
                };
                panel(format_args!("{prefix} s{}", i + 1))
            }
            Add => {
                ensure!(
                    !t.checkpoints.is_full() && self.live.stance != carve_plugins::Stance::Spectate,
                    "Cannot save here"
                );
                panel(format_args!("!saveloc"))
            }
            Delete(i) | Teleport(i) | Select(i) => {
                ensure!(i < t.checkpoints.len(), "Choose a checkpoint");
                self.selected = i;
                self.bound();
                match action {
                    Delete(_) => panel(format_args!("!delsave {}", i + 1)),
                    Teleport(_) => overlay::command(&format!("!tele {}", i + 1)),
                    _ => Ok(Intent::None),
                }
            }
            Step(next) => {
                let n = t.checkpoints.len();
                ensure!(n != 0, "No checkpoints");
                self.selected = if next {
                    (self.selected + 1) % n
                } else {
                    (self.selected + n - 1) % n
                };
                self.bound();
                Ok(Intent::None)
            }
            ClearAll => {
                ensure!(!t.checkpoints.is_empty(), "No checkpoints");
                self.confirm(Confirm::Checkpoints);
                Ok(Intent::None)
            }
        }
    }
}
