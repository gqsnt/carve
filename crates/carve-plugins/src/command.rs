//! One spelling table for text input, help, key bindings and completion.
//! Only the verb is normalized. Preserve the user's spelling in arguments.
use super::*;
use carve_sim::{Equip, Style};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Moderation {
    Ban,
    Unban,
    Mute,
    Kick,
    Report,
    SetTier,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Chat {
    Direct,
    Ignore,
    World,
    Hub,
    Staff,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    Help,
    Restart,
    Main,
    Bonus,
    Bonuses,
    Stage,
    Style,
    SetStyle(Style),
    Shortcut(Style),
    Equip(Equip),
    StageBest,
    BonusBest,
    Maps,
    MapInfo,
    Hide,
    RockTheVote,
    Nominate,
    NextMap,
    Extend,
    Vote,
    VoteChoice(u8),
    Follow,
    WorldRecord,
    PersonalBest,
    MapsLeft,
    Top,
    Rank,
    Zone,
    Zones,
    Save,
    Teleport,
    TeleportTo(usize),
    Previous,
    Next,
    Noclip,
    Practice,
    Repeat,
    End,
    ClearSaves,
    DeleteSave,
    Ghost,
    Replay,
    Spectate,
    Seek,
    Widget,
    Mode,
    Invalidate,
    DeleteRecord,
    Saves,
    Channel,
    World,
    Admin(Moderation),
    Chat(Chat),
    Custom,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Handler {
    Navigation,
    Surf,
    Maps,
    Timing,
    Records,
    Practice,
    Replays,
    Presentation,
}
impl Action {
    pub(super) fn handler(self) -> Option<Handler> {
        use Action::*;
        Some(match self {
            Restart | Main | Bonus | Bonuses | Stage | Style | SetStyle(_) | Shortcut(_)
            | Equip(_) => Handler::Navigation,
            StageBest | BonusBest => Handler::Surf,
            Maps | MapInfo | Hide => Handler::Maps,
            Zone | Zones => Handler::Timing,
            WorldRecord | PersonalBest | MapsLeft | Top | Rank => Handler::Records,
            Save | Teleport | TeleportTo(_) | Previous | Next | Noclip | Practice | End
            | ClearSaves | DeleteSave | Repeat => Handler::Practice,
            Ghost | Replay | Spectate | Seek => Handler::Replays,
            Widget => Handler::Presentation,
            _ => return None,
        })
    }

    fn shortcut(self, mode: Option<Mode>, f: Features) -> bool {
        use Action::*;
        match self {
            Admin(_) | Invalidate | DeleteRecord | Zone | Zones | Widget | Mode | Chat(_)
            | Custom => false,
            Shortcut(_) => mode != Some(carve_sim::Mode::Surf),
            Repeat => mode != Some(carve_sim::Mode::Bhop) && f.practice && f.zones,
            StageBest | BonusBest => mode != Some(carve_sim::Mode::Bhop) && f.zones,
            WorldRecord | PersonalBest | MapsLeft | Top | Rank => f.zones,
            Saves | Save | Teleport | TeleportTo(_) | Previous | Next | Noclip | Practice | End
            | ClearSaves | DeleteSave => f.practice,
            Ghost | Replay | Spectate | Seek => f.replays,
            RockTheVote | Nominate | Extend | NextMap | Vote | VoteChoice(_) => f.mapvote,
            _ => true,
        }
    }
}

impl std::fmt::Display for Moderation {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(
            ENTRIES
                .iter()
                .find(|e| e.action == Action::Admin(*self))
                .map_or("moderation", |e| e.word),
        )
    }
}
struct Entry {
    word: &'static str,
    action: Action,
    hint: bool,
}
const fn entry(word: &'static str, action: Action) -> Entry {
    Entry {
        word,
        action,
        hint: false,
    }
}
const fn hint(word: &'static str, action: Action) -> Entry {
    Entry {
        word,
        action,
        hint: true,
    }
}
const ENTRIES: &[Entry] = &[
    entry("1", Action::VoteChoice(1)),
    entry("2", Action::VoteChoice(2)),
    entry("3", Action::VoteChoice(3)),
    entry("4", Action::VoteChoice(4)),
    entry("5", Action::VoteChoice(5)),
    entry("admin", Action::Chat(Chat::Staff)),
    entry("auto", Action::Shortcut(Style::Normal)),
    hint("b", Action::Bonus),
    entry("ban", Action::Admin(Moderation::Ban)),
    entry("bonus", Action::Bonus),
    hint("bonuses", Action::Bonuses),
    hint("bot", Action::Replay),
    entry("channel", Action::Channel),
    entry("clearsaves", Action::ClearSaves),
    entry("commands", Action::Help),
    hint("cp", Action::Saves),
    entry("deletesave", Action::DeleteSave),
    entry("delloc", Action::DeleteSave),
    hint("delsave", Action::DeleteSave),
    entry("delwr", Action::DeleteRecord),
    entry("drop", Action::Equip(Equip::Drop)),
    entry("end", Action::End),
    hint("extend", Action::Extend),
    entry("follow", Action::Follow),
    hint("ghost", Action::Ghost),
    entry("glock", Action::Equip(Equip::Glock)),
    entry("halfside", Action::Shortcut(Style::HalfSideways)),
    entry("halfsideways", Action::Shortcut(Style::HalfSideways)),
    entry("help", Action::Help),
    hint("hide", Action::Hide),
    entry("hsw", Action::Shortcut(Style::HalfSideways)),
    entry("hub", Action::Chat(Chat::Hub)),
    entry("ignore", Action::Chat(Chat::Ignore)),
    entry("invalidate", Action::Invalidate),
    entry("kick", Action::Admin(Moderation::Kick)),
    entry("knife", Action::Equip(Equip::Knife)),
    entry("lastinv", Action::Equip(Equip::Last)),
    entry("le", Action::Shortcut(Style::Scroll)),
    entry("legit", Action::Shortcut(Style::Scroll)),
    entry("lg", Action::Shortcut(Style::LowGravity)),
    entry("lowgrav", Action::Shortcut(Style::LowGravity)),
    entry("lowgravity", Action::Shortcut(Style::LowGravity)),
    hint("m", Action::Main),
    entry("main", Action::Main),
    hint("mapinfo", Action::MapInfo),
    entry("maplist", Action::Maps),
    hint("maps", Action::Maps),
    hint("mapsleft", Action::MapsLeft),
    entry("maptop", Action::Top),
    entry("mode", Action::Mode),
    entry("mute", Action::Admin(Moderation::Mute)),
    entry("n", Action::Noclip),
    hint("next", Action::Next),
    entry("nextmap", Action::NextMap),
    entry("nm", Action::Shortcut(Style::Normal)),
    hint("noclip", Action::Noclip),
    entry("nom", Action::Nominate),
    hint("nominate", Action::Nominate),
    entry("normal", Action::Shortcut(Style::Normal)),
    entry("p", Action::Practice),
    entry("pm", Action::Chat(Chat::Direct)),
    hint("pr", Action::PersonalBest),
    entry("practice", Action::Practice),
    hint("prev", Action::Previous),
    hint("r", Action::Restart),
    hint("rank", Action::Rank),
    entry("repeat", Action::Repeat),
    entry("replay", Action::Replay),
    entry("report", Action::Admin(Moderation::Report)),
    entry("restart", Action::Restart),
    entry("rockthevote", Action::RockTheVote),
    hint("rtv", Action::RockTheVote),
    hint("s", Action::Stage),
    hint("save", Action::Save),
    entry("saveloc", Action::Save),
    entry("saves", Action::Saves),
    entry("scout", Action::Equip(Equip::Scout)),
    entry("scr", Action::Shortcut(Style::Scroll)),
    entry("scroll", Action::Shortcut(Style::Scroll)),
    hint("seek", Action::Seek),
    entry("settier", Action::Admin(Moderation::SetTier)),
    entry("side", Action::Shortcut(Style::Sideways)),
    entry("sideways", Action::Shortcut(Style::Sideways)),
    entry("slot1", Action::Equip(Equip::Scout)),
    entry("slot2", Action::Equip(Equip::Secondary)),
    entry("slot3", Action::Equip(Equip::Knife)),
    hint("spec", Action::Spectate),
    entry("spectate", Action::Spectate),
    entry("staff", Action::Chat(Chat::Staff)),
    entry("stage", Action::Stage),
    hint("style", Action::Style),
    entry("styles", Action::Style),
    entry("sw", Action::Shortcut(Style::Sideways)),
    hint("tele", Action::Teleport),
    entry("telenext", Action::Next),
    entry("teleprev", Action::Previous),
    hint("top", Action::Top),
    entry("unban", Action::Admin(Moderation::Unban)),
    entry("usp", Action::Equip(Equip::Usp)),
    entry("vote", Action::Vote),
    entry("w", Action::Shortcut(Style::WOnly)),
    entry("widget", Action::Widget),
    entry("wonly", Action::Shortcut(Style::WOnly)),
    entry("world", Action::World),
    hint("wr", Action::WorldRecord),
    hint("wrb", Action::BonusBest),
    hint("wrs", Action::StageBest),
    hint("zone", Action::Zone),
    entry("zones", Action::Zones),
];

#[derive(Clone, Copy, Debug)]
pub struct Command<'a> {
    pub action: Action,
    pub args: &'a str,
    pub name: ArrayString<20>,
    repeat: Option<bool>,
}
impl<'a> Command<'a> {
    /// Sheet actions already have a trusted verb. Their arguments still
    /// go through the same feature and permission checks as typed input.
    pub fn new(action: Action, args: &'a str) -> Self {
        Self {
            action,
            args,
            name: ArrayString::new(),
            repeat: None,
        }
    }
    /// Distinguish a stage shortcut from its repeat/practice form.
    pub fn repeat(&self) -> Option<bool> {
        self.repeat
    }
}

fn shorthand(name: &str) -> Option<Action> {
    let (kind, digits) = name.split_at_checked(1)?;
    let (action, digits) = match kind {
        "s" => (
            Action::Stage,
            digits.strip_suffix(['a', 'b']).unwrap_or(digits),
        ),
        "b" => (Action::Bonus, digits),
        _ => return None,
    };
    (!digits.is_empty() && digits.bytes().all(|v| v.is_ascii_digit())).then_some(action)
}

pub struct CommandTable;
impl CommandTable {
    fn lookup(name: &str) -> Option<&'static Entry> {
        ENTRIES
            .binary_search_by_key(&name, |e| e.word)
            .ok()
            .map(|i| &ENTRIES[i])
    }
    pub(super) fn reserved(name: &str) -> bool {
        Self::lookup(name).is_some() || shorthand(name).is_some() || name == "say"
    }
    /// In-process plugin callers never interpret bare text as chat.
    pub fn parse(line: &str) -> Result<Command<'_>> {
        Self::tokenize(line, false)
    }
    pub fn player(line: &str) -> Result<Command<'_>> {
        Self::tokenize(line, true)
    }
    fn tokenize(line: &str, player: bool) -> Result<Command<'_>> {
        ensure!(
            line.len() <= NOTICE_BYTES && !line.chars().any(char::is_control),
            "invalid command"
        );
        let text = line.trim();
        ensure!(!text.is_empty(), "empty command");
        let text = if player && let Some(say) = text.strip_prefix("say ") {
            let say = say.trim();
            if !say.starts_with(['!', '/']) {
                return Ok(Command::new(Action::Chat(Chat::World), say));
            }
            say
        } else {
            text
        };
        let slash = text.starts_with('/');
        let text = text.trim_start_matches(['!', '/']);
        let (word, args) = text
            .split_once(char::is_whitespace)
            .map_or((text, ""), |(op, a)| (op, a.trim()));
        let word = if word.get(..3).is_some_and(|p| p.eq_ignore_ascii_case("sm_")) {
            &word[3..]
        } else {
            word
        };
        let mut name = ArrayString::<20>::from(word)
            .ok()
            .context("command too long")?;
        name.make_ascii_lowercase();
        ensure!(!name.is_empty(), "empty command");
        if let Some(action) = shorthand(&name) {
            let repeat =
                action == Action::Stage && matches!(args, "" | "p" | "practice" | "repeat");
            ensure!(args.is_empty() || repeat, "unexpected shortcut arguments");
            return Ok(Command {
                action,
                name,
                args: &word[1..],
                repeat: repeat.then_some(!args.is_empty()),
            });
        }
        let action = match Self::lookup(&name).map(|e| e.action) {
            Some(Action::World) if slash => Action::Chat(Chat::World),
            Some(Action::Chat(_)) if !slash => Action::Custom,
            Some(action) => action,
            None => Action::Custom,
        };
        Ok(Command {
            action,
            args,
            name,
            repeat: None,
        })
    }

    pub(super) fn help(setup: &Setup) -> ArrayString<NOTICE_BYTES> {
        let mut out = ArrayString::new();
        for entry in ENTRIES.iter().filter(|e| e.hint) {
            if entry.action.shortcut(Some(setup.mode), setup.features)
                || entry.action == Action::Zone && setup.features.zones
            {
                if !out.is_empty() {
                    out.push(' ');
                }
                out.push('!');
                out.push_str(entry.word);
            }
        }
        out
    }
}

pub fn bindable(name: &str) -> bool {
    shorthand(name).is_some()
        || CommandTable::lookup(name).is_some_and(|e| e.action.shortcut(None, Features::ALL))
}
pub fn runner_commands(mode: Option<Mode>, f: Features) -> impl Iterator<Item = &'static str> {
    ENTRIES
        .iter()
        .filter(move |e| e.action.shortcut(mode, f))
        .map(|e| e.word)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn one_sorted_command_table() {
        assert!(ENTRIES.windows(2).all(|pair| pair[0].word < pair[1].word));
        for e in ENTRIES {
            assert!(e.word.len() <= 20);
            let line = format!(
                "  {}SM_{}  Arg  ",
                if matches!(e.action, Action::Chat(_)) {
                    "/"
                } else {
                    "!"
                },
                e.word.to_ascii_uppercase()
            );
            let cmd = CommandTable::player(&line).unwrap();
            assert_eq!(cmd.action, e.action);
            assert_eq!(cmd.args, "Arg");
        }
        for word in runner_commands(None, Features::ALL) {
            assert!(bindable(word));
        }
        for word in ["ban", "delwr", "zone", "invalidate", "pm"] {
            assert!(!bindable(word));
        }
        for mode in [Mode::Bhop, Mode::Surf] {
            let mut setup = Setup::for_map("test");
            setup.mode = mode;
            let help = CommandTable::help(&setup);
            assert!(help.contains("!r") && help.contains("!maps") && help.contains("!rtv"));
        }
        assert!(CommandTable::parse("abcdefghijklmnopqrstuv").is_err());
        assert_eq!(
            CommandTable::parse("/Sm_S2a p").unwrap().repeat(),
            Some(true)
        );
        assert_eq!(
            CommandTable::player("say !TOP").unwrap().action,
            Action::Top
        );
        assert_eq!(
            CommandTable::player("/world hey").unwrap().action,
            Action::Chat(Chat::World)
        );
        assert_eq!(
            CommandTable::player("!world 1").unwrap().action,
            Action::World
        );
    }
}
