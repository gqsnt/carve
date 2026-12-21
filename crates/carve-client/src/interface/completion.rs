//! Complete a line on explicit Tab. Walk the local catalog without retaining
//! a copy, and never dispatch a suggestion until the user submits it.
#[cfg(test)]
use super::Interface;
use super::{ClientModal, TextPane};
use crate::config::ClientConfig;
use carve_net::Text;
use carve_plugins::{Features, runner_commands};
use carve_server::MapFile;
use carve_sim::{Mode, Style};
use std::fmt::Write;

#[derive(Default)]
pub(super) struct Cycle {
    original: Text,
    index: usize,
    count: usize,
}

fn prefix(word: &str, query: &str) -> bool {
    word.get(..query.len())
        .is_some_and(|p| p.eq_ignore_ascii_case(query))
}
fn contains(word: &str, query: &str) -> bool {
    query.is_empty()
        || word
            .as_bytes()
            .windows(query.len())
            .any(|p| p.eq_ignore_ascii_case(query.as_bytes()))
}

impl Cycle {
    fn next(
        &mut self,
        chat: bool,
        maps: &[MapFile],
        config: &ClientConfig,
        active: Option<(Mode, Features)>,
    ) -> Text {
        let line = self.original.trim_start();
        let wanted = self.index;
        let mut count = 0;
        let mut answer = self.original;
        let mut add = |start: &str, value: &str| {
            if start.len() + value.len() > carve_net::TEXT - 4 {
                return;
            }
            if count == wanted {
                answer.clear();
                let _ = write!(answer, "{start}{value}");
            }
            count += 1;
        };
        let (word, args) = line
            .split_once(' ')
            .map_or((line, None), |(w, a)| (w, Some(a.trim())));
        let tag = if word.starts_with(['!', '/']) {
            &word[..1]
        } else if prefix(word, "sm_") {
            &word[..3]
        } else {
            ""
        };
        let query = &word[tag.len()..];
        let local = !chat && tag.is_empty();
        let plugin = active.is_some() && (!chat || matches!(tag, "!" | "/"));
        if let Some(args) = args {
            let start = &line[..word.len() + 1];
            if matches!(tag, "!" | "/") && query.eq_ignore_ascii_case("ssj") {
                for option in ["off", "every", "6"] {
                    if prefix(option, args) {
                        add(start, option);
                    }
                }
            } else if (local && query.eq_ignore_ascii_case("map"))
                || (plugin
                    && active.is_some_and(|(_, f)| f.mapvote)
                    && (query.eq_ignore_ascii_case("nominate")
                        || query.eq_ignore_ascii_case("nom")))
            {
                let pattern = args.trim_matches('"');
                for m in maps {
                    if contains(&m.name, pattern) {
                        add(start, &m.name);
                    }
                }
            } else if plugin
                && active.is_some_and(|(_, f)| f.replays)
                && ["spec", "spectate", "ghost", "replay", "bot"]
                    .iter()
                    .any(|v| query.eq_ignore_ascii_case(v))
            {
                for target in [
                    "wr", "pr", "next", "g1", "g2", "g3", "g4", "g5", "g6", "off", "both",
                ] {
                    if prefix(target, args)
                        && (target != "both" || query.eq_ignore_ascii_case("ghost"))
                    {
                        add(start, target);
                    }
                }
            } else if local && query.eq_ignore_ascii_case("connect") {
                let known = &config.favorites;
                for target in known.iter().chain(
                    config
                        .recent
                        .iter()
                        .filter(|r| !known.iter().any(|f| f.address == r.address)),
                ) {
                    let mut addr = Text::new();
                    let _ = write!(addr, "{}", target.address);
                    if prefix(&addr, args) || contains(&target.name, args) {
                        add(start, &addr);
                    }
                }
            } else if plugin
                && (query.eq_ignore_ascii_case("style") || query.eq_ignore_ascii_case("styles"))
            {
                for style in Style::ALL {
                    if prefix(style.label(), args) {
                        add(start, style.label());
                    }
                }
            }
        } else {
            let mut word = |name: &str| {
                if prefix(name, query) {
                    add(tag, name);
                }
            };
            if local {
                for name in [
                    "map ",
                    "connect ",
                    "disconnect",
                    "quit",
                    "fullscreen",
                    "clear",
                ] {
                    word(name);
                }
                if active.is_some() {
                    for name in [
                        "settings",
                        "sensitivity ",
                        "resume",
                        "zones",
                        "stats",
                        "hud",
                        "say ",
                    ] {
                        word(name);
                    }
                }
            }
            if matches!(tag, "!" | "/") {
                word("ssj");
            }
            if plugin && let Some((mode, features)) = active {
                for name in runner_commands(Some(mode), features) {
                    word(name);
                }
                // Do not complete a short server command like !pr into
                // a local toggle, even when the Hub disables that command.
                if matches!(tag, "!" | "/") && query.len() >= 3 {
                    for command in ["probe", "showclips", "showtriggers", "showpush"] {
                        word(command);
                    }
                }
            }
        }
        self.count = count;
        self.index = if wanted + 1 >= count { 0 } else { wanted + 1 };
        answer
    }
}
impl TextPane {
    pub fn complete(
        &mut self,
        modal: ClientModal,
        maps: &[MapFile],
        config: &ClientConfig,
        active: Option<(Mode, Features)>,
    ) {
        let c = self.cycle.get_or_insert_with(|| Cycle {
            original: self.input,
            ..Cycle::default()
        });
        self.input = c.next(modal == ClientModal::Chat, maps, config, active);
        self.caret = self.input.len();
        self.all = false;
    }
    pub(crate) fn command_hint(&self, active: Option<Mode>) -> Option<Text> {
        let input = self.input.trim();
        if input.is_empty() || self.cycle.is_some() || input.contains(' ') {
            return None;
        }
        let query = input.trim_start_matches(['!', '/']);
        let mut hint = Text::new();
        let local = [
            "map",
            "connect",
            "disconnect",
            "quit",
            "fullscreen",
            "clear",
            "settings",
            "sensitivity",
            "resume",
            "zones",
            "stats",
            "hud",
            "say",
        ];
        let words = local
            .into_iter()
            .filter(|_| input == query)
            .chain(["ssj"].into_iter().filter(|_| input != query))
            .chain(runner_commands(active, Features::ALL).filter(|_| active.is_some()));
        for cmd in words.filter(|word| prefix(word, query)).take(4) {
            let _ = write!(hint, "  {cmd}");
        }
        (!hint.is_empty()).then_some(hint)
    }
    pub fn matches(&self) -> Option<(usize, usize)> {
        let c = self.cycle.as_ref()?;
        Some((if c.index == 0 { c.count } else { c.index }, c.count))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Endpoint;
    use winit::keyboard::KeyCode::*;

    #[test]
    fn completion_cycles_only_local_files_and_distinct_addresses() -> anyhow::Result<()> {
        let maps = ["bhop_lego2", "surf_me", "surf_mellow"].map(|name| MapFile {
            name: name.into(),
            path: name.into(),
            bytes: 42,
        });
        let mut cfg = ClientConfig::default();
        for n in 1..=2 {
            cfg.remember(Endpoint {
                address: format!("127.0.0.1:2702{n}").parse()?,
                name: format!("Carve {n}"),
            });
        }
        cfg.toggle_favorite(cfg.recent[1].clone())?;
        let mut ui = Interface::default();
        ui.text.insert("map _Me");
        for (i, name) in [(1, "surf_me"), (2, "surf_mellow"), (1, "surf_me")] {
            ui.text.complete(ClientModal::Console, &maps, &cfg, None);
            assert_eq!(ui.text.input.as_str(), format!("map {name}"));
            assert_eq!(ui.text.matches(), Some((i, 2)));
        }
        ui.text.text_key(KeyA, None, true);
        ui.text.insert("connect car");
        for n in [1, 2, 1] {
            ui.text.complete(ClientModal::Console, &maps, &cfg, None);
            assert_eq!(ui.text.input.as_str(), format!("connect 127.0.0.1:2702{n}"));
            assert_eq!(ui.text.matches(), Some((n, 2)));
        }
        ui.text.insert("4");
        assert_eq!(ui.text.matches(), None);
        Ok(())
    }

    #[test]
    fn commands_respect_the_session_and_chat_context() {
        for (panel, mode, f, input, result) in [
            (
                ClientModal::Chat,
                Mode::Surf,
                Features::ALL,
                "!ssj e",
                "!ssj every",
            ),
            (
                ClientModal::Console,
                Mode::Bhop,
                Features::ALL,
                "!ssj",
                "!ssj",
            ),
            (
                ClientModal::Chat,
                Mode::Surf,
                Features::ALL,
                "conne",
                "conne",
            ),
            (ClientModal::Chat, Mode::Surf, Features::ALL, "!wrs", "!wrs"),
            (
                ClientModal::Chat,
                Mode::Surf,
                Features::ALL,
                "!spec p",
                "!spec pr",
            ),
            (
                ClientModal::Chat,
                Mode::Bhop,
                Features::ALL,
                "!ghost N",
                "!ghost next",
            ),
            (ClientModal::Chat, Mode::Surf, Features::ALL, "/wrb", "/wrb"),
            (
                ClientModal::Chat,
                Mode::Surf,
                Features::ALL,
                "/prob",
                "/probe",
            ),
            (
                ClientModal::Chat,
                Mode::Bhop,
                Features::NONE,
                "!showp",
                "!showpush",
            ),
            (ClientModal::Chat, Mode::Bhop, Features::ALL, "!wrs", "!wrs"),
            (
                ClientModal::Chat,
                Mode::Surf,
                Features::NONE,
                "!gho",
                "!gho",
            ),
            (
                ClientModal::Chat,
                Mode::Surf,
                Features::ALL,
                "!gho",
                "!ghost",
            ),
            (
                ClientModal::Chat,
                Mode::Bhop,
                Features::NONE,
                "!gho",
                "!gho",
            ),
            (
                ClientModal::Chat,
                Mode::Bhop,
                Features::ALL,
                "!gho",
                "!ghost",
            ),
            (
                ClientModal::Console,
                Mode::Surf,
                Features::ALL,
                "sm_gho",
                "sm_ghost",
            ),
            (
                ClientModal::Console,
                Mode::Surf,
                Features::NONE,
                "sm_gho",
                "sm_gho",
            ),
            (
                ClientModal::Chat,
                Mode::Surf,
                Features::NONE,
                "!sav",
                "!sav",
            ),
            (
                ClientModal::Chat,
                Mode::Surf,
                Features::NONE,
                "!nomi",
                "!nomi",
            ),
            (
                ClientModal::Console,
                Mode::Bhop,
                Features::NONE,
                "!pr",
                "!pr",
            ),
            (
                ClientModal::Console,
                Mode::Bhop,
                Features::ALL,
                "!style low",
                "!style Low-Grav",
            ),
        ] {
            let mut ui = Interface::default();
            ui.text.insert(input);
            ui.text
                .complete(panel, &[], &ClientConfig::default(), Some((mode, f)));
            assert_eq!(ui.text.input.as_str(), result);
            if matches!(input, "!wrs" | "/wrb") {
                assert_eq!(
                    ui.text.matches(),
                    if mode == Mode::Surf {
                        Some((1, 1))
                    } else {
                        Some((0, 0))
                    }
                );
            }
        }
    }

    #[test]
    fn unicode_edits_capacity_scroll_and_draft_restore() {
        let mut ui = Interface::default();
        ui.text.insert("hello éè🙂");
        ui.text.text_key(ArrowLeft, None, false);
        ui.text.text_key(Backspace, None, false);
        ui.text.insert("λ");
        assert_eq!(ui.text.spans(), ("hello éλ", "🙂", false));
        ui.text.text_key(ArrowLeft, None, false);
        ui.text.text_key(Delete, None, false);
        assert_eq!(ui.text.spans(), ("hello é", "🙂", false));
        ui.text.insert(&"a".repeat(300));
        assert_eq!(ui.text.input.len(), 188);
        assert_eq!(ui.text.spans().1, "🙂");
        ui.text.remember(ui.text.input);
        ui.text.insert("draft!");
        ui.text.text_key(ArrowUp, None, false);
        assert_eq!(ui.text.input.len(), 188);
        ui.text.text_key(ArrowDown, None, false);
        assert_eq!(ui.text.spans(), ("draft!", "", false));
        for _ in 0..99 {
            ui.message("ok");
        }
        ui.text.scroll_lines(222);
        assert_eq!(ui.text.scroll, 63);
        ui.text.text_key(PageDown, None, false);
        assert_eq!(ui.text.scroll, 60);
        ui.message("new");
        assert_eq!(ui.text.scroll, 61);
    }
}
