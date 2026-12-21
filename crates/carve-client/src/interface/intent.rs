//! Classify ordered commands once, at the same boundary for text entry,
//! binds, startup commands and menu buttons. The original bounded line is
//! retained for transmission. Protection never parses text.
use super::{Game, Intent, Text, zone_editor};
use crate::input::InputOwner;
use carve_net::{
    browse,
    menu::{Choice, Kind},
    world::Navigate,
};
use carve_plugins::{CommandTable, ReplayTarget, Stance, command::Action};
use carve_sim::game::Phase;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Room {
    Stay,
    Leave,
    Transfer,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Focus {
    Keep,
    Play,
    Practice,
    Replay,
    ToggleReplay,
    Live,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct Policy {
    interrupt: bool,
    dismiss: bool,
    room: Room,
    focus: Focus,
}

const KEEP: Policy = Policy {
    interrupt: false,
    dismiss: false,
    room: Room::Stay,
    focus: Focus::Keep,
};
const RESET: Policy = Policy {
    interrupt: true,
    dismiss: true,
    ..KEEP
};
const PRACTICE: Policy = Policy {
    focus: Focus::Practice,
    ..RESET
};
const REPLAY: Policy = Policy {
    focus: Focus::Replay,
    ..RESET
};
const TRAVEL: Policy = Policy {
    room: Room::Transfer,
    ..RESET
};
const LEAVE: Policy = Policy {
    room: Room::Leave,
    ..RESET
};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct SessionCommand {
    text: Text,
    action: Action,
    args: (u8, u8),
    repeat: Option<bool>,
    policy: Policy,
}
impl SessionCommand {
    pub fn parse(text: Text) -> Option<Self> {
        let cmd = CommandTable::parse(&text).ok()?;
        // Shorthand arguments can be inside the verb (e.g. !s2 practice).
        // Keep a checked byte range into the original UTF-8 line.
        let start = text.rfind(cmd.args)?;
        let end = start.checked_add(cmd.args.len())?;
        let args = (u8::try_from(start).ok()?, u8::try_from(end).ok()?);
        Some(Self {
            text,
            action: cmd.action,
            args,
            repeat: cmd.repeat(),
            policy: classify(cmd.action, cmd.args),
        })
    }
    pub fn action(self) -> Action {
        self.action
    }
    pub fn args(&self) -> &str {
        &self.text[usize::from(self.args.0)..usize::from(self.args.1)]
    }
    pub fn as_str(&self) -> &str {
        &self.text
    }
    pub fn text(self) -> Text {
        self.text
    }
}

fn classify(action: Action, args: &str) -> Policy {
    use Action::*;
    match action {
        Restart | Main | Bonus => Policy {
            focus: Focus::Play,
            ..RESET
        },
        Practice if !args.is_empty() => RESET,
        Practice | Teleport | TeleportTo(_) | Previous | Next => PRACTICE,
        End | Stage | SetStyle(_) | Shortcut(_) => RESET,
        Style => {
            if args.is_empty() {
                KEEP
            } else {
                RESET
            }
        }
        Noclip => {
            if args.is_empty() {
                RESET
            } else {
                KEEP
            }
        }
        Zone => match args.split_ascii_whitespace().next() {
            None => KEEP,
            Some(word) if word != "save" && zone_editor::local(word) => KEEP,
            Some(_) => RESET,
        },
        Ghost => {
            if args
                .split_ascii_whitespace()
                .next()
                .is_some_and(|s| s.eq_ignore_ascii_case("inspect"))
            {
                REPLAY
            } else {
                KEEP
            }
        }
        Replay | Spectate if ReplayTarget::parse(args) == Some(ReplayTarget::Off) => Policy {
            focus: Focus::Play,
            ..KEEP
        },
        Replay => REPLAY,
        Spectate => {
            if args.is_empty() {
                return Policy {
                    focus: Focus::ToggleReplay,
                    ..REPLAY
                };
            }
            if ReplayTarget::parse(args).is_some()
                || args.starts_with('#')
                || args.eq_ignore_ascii_case("pb")
            {
                return REPLAY;
            }
            if let Some((kind, key)) = args.split_once(' ') {
                if matches!(kind, "record" | "report") {
                    return REPLAY;
                }
                if kind.eq_ignore_ascii_case("live")
                    && ["prev", "next"]
                        .iter()
                        .any(|d| d.eq_ignore_ascii_case(key.trim()))
                {
                    return Policy {
                        focus: Focus::Live,
                        ..RESET
                    };
                }
            }
            Policy {
                focus: Focus::Live,
                ..TRAVEL
            }
        }
        Channel | World | Follow => TRAVEL,
        Help | Bonuses | Equip(_) | StageBest | BonusBest | Maps | MapInfo | Hide | RockTheVote
        | Nominate | NextMap | Extend | Vote | VoteChoice(_) | WorldRecord | PersonalBest
        | MapsLeft | Top | Rank | Zones | Save | ClearSaves | DeleteSave | Repeat | Seek
        | Widget | Mode | Invalidate | DeleteRecord | Saves | Admin(_) | Chat(_) | Custom => KEEP,
    }
}

impl Intent {
    pub fn command(line: Text) -> Self {
        SessionCommand::parse(line).map_or(Self::InvalidCommand, Self::Command)
    }
    pub fn panel(line: Text) -> Self {
        SessionCommand::parse(line).map_or(Self::InvalidCommand, Self::Panel)
    }
    fn policy(&self) -> Policy {
        match self {
            Self::Command(cmd) | Self::Panel(cmd) => cmd.policy,
            Self::Ask(ask, kind) => match ask.choice {
                Choice::Watch(_) => REPLAY,
                Choice::Pick(_) => match kind {
                    Kind::Styles => RESET,
                    Kind::Saves => PRACTICE,
                    Kind::Maps | Kind::Records => KEEP,
                },
                Choice::Alternate => match kind {
                    Kind::Styles => RESET,
                    Kind::Records | Kind::Maps | Kind::Saves => KEEP,
                },
                Choice::Board(_) | Choice::Close | Choice::Next | Choice::Previous => KEEP,
            },
            Self::Browse(ask) => match ask {
                browse::Ask::SpecRecord { .. } => REPLAY,
                browse::Ask::Solo(_) => TRAVEL,
                browse::Ask::Leave => LEAVE,
                browse::Ask::Catalog { .. }
                | browse::Ask::Records { .. }
                | browse::Ask::ToggleGhostRecord { .. }
                | browse::Ask::Status => KEEP,
            },
            Self::Navigate(to) => match to {
                Navigate::Watch(_) => Policy {
                    focus: Focus::Live,
                    ..TRAVEL
                },
                Navigate::World(_) | Navigate::Channel(_) => TRAVEL,
            },
            Self::Link(_) | Self::Map(_) | Self::Connect(_) | Self::Disconnect | Self::Quit => {
                LEAVE
            }
            Self::None
            | Self::InvalidCommand
            | Self::CancelLoad(_)
            | Self::Retry
            | Self::Resume
            | Self::Overlay
            | Self::Palette
            | Self::Studio
            | Self::Ssj(_)
            | Self::Inspect(_)
            | Self::CopyLink(_)
            | Self::Zones
            | Self::Console
            | Self::Settings
            | Self::Pause
            | Self::Fullscreen => KEEP,
        }
    }

    /// Aliases share confirmation, different arguments, shortcuts and
    /// different delivery paths never do.
    pub(super) fn same_effect(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Command(a), Self::Command(b)) | (Self::Panel(a), Self::Panel(b)) => {
                a.action == b.action && a.args() == b.args() && a.repeat == b.repeat
            }
            _ => self == other,
        }
    }

    pub fn protected(&self) -> bool {
        self.policy().interrupt
    }
    pub fn resets_finish(&self) -> bool {
        self.policy().dismiss
    }
    pub fn transfer_request(&self) -> bool {
        self.policy().room == Room::Transfer
    }
    pub(super) fn leaves_room(&self) -> bool {
        self.policy().room != Room::Stay
    }
    pub fn confirms_room_change(&self, game: &Game) -> bool {
        self.leaves_room()
            && game
                .status()
                .is_some_and(|s| s.place == browse::Place::Solo)
            && (game.view.hud.saved > 0
                || game.view.hud.phase == Phase::Running
                || game
                    .tools()
                    .is_some_and(|t| t.saved.iter().any(Option::is_some) || t.finish.is_some()))
    }
    pub fn back(&self, stance: Stance) -> bool {
        self.policy().focus == Focus::Play
            || self.policy().focus == Focus::ToggleReplay && stance == Stance::Spectate
    }
    pub fn watch(&self) -> bool {
        matches!(
            self.policy().focus,
            Focus::Replay | Focus::ToggleReplay | Focus::Live
        )
    }
    pub(super) fn replay_camera(&self) -> bool {
        matches!(self.policy().focus, Focus::Replay | Focus::ToggleReplay)
    }
    pub fn enters_practice_from_spectate(&self, stance: Stance) -> bool {
        stance == Stance::Spectate && self.policy().focus == Focus::Practice
    }
    pub(super) fn command_owner(&self, stance: Stance) -> Option<InputOwner> {
        if self.back(stance) {
            Some(InputOwner::Play)
        } else if self.watch() || self.enters_practice_from_spectate(stance) {
            Some(InputOwner::Watch)
        } else {
            None
        }
    }
}
