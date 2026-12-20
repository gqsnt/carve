//! Local tabs contain channel names. The union is subscribed on the server,
//! the selected tab is filtered locally. Leases may differ between worlds.
use anyhow::{Result, ensure};
use carve_net::{
    Text,
    chat::{self, Channels, Span, bit},
};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, time::Duration};

pub const LOCAL_SSJ: u8 = 8;

fn channels(catalog: &Channels) -> impl Iterator<Item = (u8, &str)> {
    chat::CORE
        .into_iter()
        .chain([(LOCAL_SSJ, "ssj")])
        .chain(catalog.all().skip(chat::CORE.len()))
}

#[derive(Default, Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SendTo {
    #[default]
    World,
    Hub,
    // Old profiles may select a retired private stream. Never redirect
    // those messages to a public channel. Direct requires a recipient.
    #[serde(alias = "party")]
    Direct,
    Staff,
}
impl SendTo {
    pub fn label(self) -> &'static str {
        match self {
            Self::World => "World",
            Self::Hub => "Hub",
            Self::Direct => "Direct",
            Self::Staff => "Staff",
        }
    }
    pub fn prefix(self) -> Option<&'static str> {
        match self {
            Self::World => Some("say "),
            Self::Hub => Some("/hub "),
            Self::Direct => None,
            Self::Staff => Some("/staff "),
        }
    }
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Tab {
    pub title: String,
    #[serde(default)]
    pub send: SendTo,
    #[serde(default)]
    pub all: bool,
    #[serde(default)]
    pub channels: BTreeMap<String, bool>,
}
impl Tab {
    pub fn shows(&self, name: &str) -> bool {
        name == "system" || self.channels.get(name).copied().unwrap_or(self.all)
    }
    fn mask(&self, catalog: &Channels) -> u64 {
        channels(catalog)
            .filter(|(_, name)| self.shows(name))
            .fold(1, |m, (id, _)| m | bit(id))
    }
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Settings {
    pub active: usize,
    pub tabs: Vec<Tab>,
}
impl Default for Settings {
    fn default() -> Self {
        let tab = |title: &str, send: SendTo, all: bool, channels: &[&str]| Tab {
            title: title.into(),
            send,
            all,
            channels: channels.iter().map(|&s| (s.into(), true)).collect(),
        };
        Self {
            active: 0,
            tabs: vec![
                tab("All", SendTo::World, true, &[]),
                tab("Hub", SendTo::Hub, false, &["hub", "events"]),
                tab("Direct", SendTo::Direct, false, &["direct"]),
                tab("Records", SendTo::World, false, &["records", "events"]),
            ],
        }
    }
}
impl Settings {
    pub fn validate(&self) -> Result<()> {
        ensure!(
            self.tabs.len() <= 6 && self.active < self.tabs.len(),
            "choose 1–6 chat tabs and a valid active tab"
        );
        for (i, t) in self.tabs.iter().enumerate() {
            ensure!(
                t.title.chars().count() <= 16
                    && chat::clean(&t.title)
                    && t.title == t.title.trim()
                    && !self.tabs[..i]
                        .iter()
                        .any(|a| a.title.eq_ignore_ascii_case(&t.title)),
                "invalid or duplicate chat tab title"
            );
            ensure!(
                t.channels.len() <= 128
                    && t.channels.keys().all(|s| chat::valid_channel(s))
                    && t.channels.get("system") != Some(&false),
                "use named channels and keep system enabled"
            );
        }
        Ok(())
    }
}
/// All offsets are UTF-8 byte boundaries in the immutable line. Unmarked
/// SSJ text uses the secondary ink, including labels and separators.
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub enum SsjTone {
    #[default]
    Sub,
    Paper,
    Mint,
    Amber,
    Coral,
}
#[derive(Debug, Clone, Copy)]
pub struct Line {
    pub colors: [(u8, u8, SsjTone); 16],
    pub tone: carve_net::NoticeTone,
    pub span: Span,
    pub text: Text,
    pub life: Duration,
}
impl Line {
    pub fn as_str(&self) -> &str {
        &self.text
    }
}
impl std::fmt::Display for Line {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.text)
    }
}

pub struct Chat {
    pub cfg: Settings,
    pub channels: Channels,
    pub page: usize,
    pub filters_open: bool,
    selected: u64,
    subscribed: Option<u64>,
}
impl Default for Chat {
    fn default() -> Self {
        Self {
            cfg: Default::default(),
            channels: Default::default(),
            page: 0,
            filters_open: false,
            selected: u64::MAX,
            subscribed: None,
        }
    }
}
impl Chat {
    pub fn catalog(&self) -> impl Iterator<Item = (u8, &str)> {
        channels(&self.channels)
    }
    pub fn invalidate(&mut self) {
        self.page = 0;
        self.subscribed = None;
    }
    pub fn active(&self) -> &Tab {
        &self.cfg.tabs[self.cfg.active]
    }
    pub fn shows(&self, line: &Line) -> bool {
        self.selected & bit(line.span.channel) != 0
    }
    pub fn sync(&mut self, game: &mut crate::game::Game) -> Result<()> {
        // The channel map is append-only during a connection.
        if self.subscribed.is_some()
            && self.channels.plugin_count() == game.channels().plugin_count()
        {
            return Ok(());
        }
        self.channels.clone_from(game.channels());
        self.refresh(game)
    }
    pub fn refresh(&mut self, game: &mut crate::game::Game) -> Result<()> {
        self.selected = self.active().mask(&self.channels);
        let all = self
            .cfg
            .tabs
            .iter()
            .fold(1, |m, t| m | t.mask(&self.channels));
        let all = all & !bit(LOCAL_SSJ);
        if self.subscribed != Some(all) {
            self.subscribed = None;
            game.subscribe(all)?;
            self.subscribed = Some(all);
        }
        Ok(())
    }
    pub fn pages(&self) -> usize {
        (chat::CORE.len() + 1 + self.channels.plugin_count()).div_ceil(8)
    }
    pub fn click(&mut self, g: Geometry, p: [f32; 2]) -> bool {
        for i in 0..self.cfg.tabs.len() {
            if hit(g.tab(i, self.cfg.tabs.len()), p) {
                self.cfg.active = i;
                return true;
            }
        }
        if hit(g.target(), p) {
            let t = &mut self.cfg.tabs[self.cfg.active];
            t.send = match t.send {
                SendTo::World => SendTo::Hub,
                SendTo::Hub => SendTo::Direct,
                SendTo::Direct | SendTo::Staff => SendTo::World,
            };
            return true;
        }
        if hit(g.gear(), p) {
            self.filters_open ^= true;
            return false;
        }
        if !self.filters_open {
            return false;
        }
        if self.pages() > 1 && hit(g.more(), p) {
            self.page = (self.page + 1) % self.pages();
            return false;
        }
        for (i, (id, name)) in channels(&self.channels)
            .skip(self.page * 8)
            .take(8)
            .enumerate()
        {
            if id != chat::SYSTEM && hit(g.check(i), p) {
                let t = &mut self.cfg.tabs[self.cfg.active];
                let toggled = !t.shows(name);
                if toggled == t.all {
                    t.channels.remove(name);
                } else {
                    t.channels.insert(name.into(), toggled);
                }
                return true;
            }
        }
        false
    }
}
fn hit([x, y, w, h]: [f32; 4], p: [f32; 2]) -> bool {
    (x..x + w).contains(&p[0]) && (y..y + h).contains(&p[1])
}
/// Shared by the HUD and hit-testing. The full panel is anchored while
/// typing. The studio controls the collapsed feed used while running.
#[derive(Clone, Copy)]
pub struct Geometry {
    pub rect: [f32; 4],
}
impl Geometry {
    pub fn chat(size: [f32; 2], preset: crate::config::Height) -> Self {
        Self::panel(size, preset, false)
    }
    pub fn console(size: [f32; 2], preset: crate::config::Height) -> Self {
        Self::panel(size, preset, true)
    }
    fn panel([w, h]: [f32; 2], preset: crate::config::Height, console: bool) -> Self {
        use crate::config::Height::*;
        let height: f32 = match (console, preset) {
            (false, Compact) => 240.,
            (false, Normal) => 340.,
            (false, Expanded) => 480.,
            (true, Compact) => 260.,
            (true, Normal) => 380.,
            (true, Expanded) => 540.,
        };
        let height = height.min(0.92 * h);
        let width = if console {
            (0.74 * w).min(860.)
        } else {
            (0.44 * w).clamp(465., 560.).min(w - 24.)
        };
        let (x, y) = if console {
            ((w - width) / 2., h * 0.024)
        } else {
            (w * 0.022, h * 0.968 - height)
        };
        Self {
            rect: [x, y, width, height],
        }
    }
    pub fn gear(&self) -> [f32; 4] {
        let [x, y, w, _] = self.rect;
        [x + w - 158., y + 6., 34., 34.]
    }
    pub fn target(&self) -> [f32; 4] {
        let [x, y, _, h] = self.rect;
        [x + 9., y + h - 41., 89., 34.]
    }
    pub fn send(&self) -> [f32; 4] {
        let [x, y, w, h] = self.rect;
        [x + w - 76., y + h - 41., 68., 34.]
    }
    pub fn submit(&self, p: [f32; 2]) -> bool {
        hit(self.send(), p)
    }
    pub fn tab(&self, i: usize, count: usize) -> [f32; 4] {
        let [x, y, w, _] = self.rect;
        let width = (w - 173.) / count as f32;
        [x + 10. + i as f32 * width, y + 8., width - 2., 30.]
    }
    pub fn check(&self, i: usize) -> [f32; 4] {
        let [x, y, w, _] = self.rect;
        let col = (w - 64.) / 4.;
        [
            x + 14. + (i % 4) as f32 * col,
            y + 44. + 22. * (i / 4) as f32,
            col - 3.,
            22.,
        ]
    }
    pub fn more(&self) -> [f32; 4] {
        let [x, y, w, _] = self.rect;
        [x + w - 47., y + 44., 36., 44.]
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Profile;
    #[test]
    fn names_rebind_tab_filters_and_survive_profile_save() -> Result<()> {
        let old: Tab = toml::from_str("title = 'Private'\nsend = 'party'")?;
        assert_eq!(old.send, SendTo::Direct);
        assert!(old.send.prefix().is_none());
        let mut c = Chat::default();
        c.channels.lease("practice")?;
        c.channels.lease("group")?;
        let size = [1280., 720.];
        let g = Geometry::chat(size, Default::default());
        let point = |[x, y, _, _]: [f32; 4]| [x + 2., y + 2.];
        assert!(c.click(g, point(g.tab(1, 4))));
        assert!(!c.click(g, point(g.check(0))));
        assert_eq!(c.active().send, SendTo::Hub);
        assert!(!c.click(g, point(g.check(1))));
        assert!(c.click(g, point(g.target())));
        assert_eq!(c.active().send, SendTo::Direct);
        assert!(c.click(g, point(g.target())));
        assert_eq!(c.active().send, SendTo::World);
        assert!(c.click(g, point(g.target())));
        assert!(!c.click(g, point(g.gear())));
        assert!(c.filters_open);
        assert!(c.click(g, point(g.check(1))));
        assert_eq!(c.catalog().nth(7), Some((LOCAL_SSJ, "ssj")));
        assert!(!c.click(g, point(g.more())));
        assert_eq!(c.catalog().nth(9), Some((17, "group")));
        assert!(c.click(g, point(g.check(1))));
        assert_eq!(
            c.active().mask(&c.channels),
            1 | bit(1) | bit(2) | bit(7) | bit(17)
        );
        let mut map = Channels::default();
        map.lease("group")?;
        assert_eq!(
            c.active().mask(&map),
            1 | bit(1) | bit(2) | bit(7) | bit(16)
        );
        let path = std::env::temp_dir().join(format!("carve-chat-{}.toml", std::process::id()));
        std::fs::write(&path, "# preferences\nname='Ben'\n")?;
        let mut profile = Profile::load(Some(path.clone()), true)?;
        profile.update(|cfg| {
            cfg.chat = c.cfg.clone();
            Ok(())
        })?;
        let new = Profile::load(Some(path.clone()), true)?;
        assert_eq!(new.data.chat, c.cfg);
        assert!(std::fs::read_to_string(&path)?.starts_with("# preferences"));
        std::fs::remove_file(path)?;
        c.cfg.tabs[0].channels.insert("system".into(), false);
        assert!(c.cfg.validate().is_err());
        Ok(())
    }
}

#[test]
fn local_ssj_is_filterable_and_never_subscribed_even_across_equal_catalog_sizes() -> Result<()> {
    use crate::{game::Game, interface::Interface};
    let mut local = crate::test_level::cinema(carve_db::Sqlite::memory()?)?;
    local.server.channels.lease("first")?;
    let mut g = Game::local(local, Default::default())?;
    let mut ui = Interface::default();
    ui.chat.sync(&mut g)?;
    assert_eq!(ui.chat.catalog().nth(7), Some((LOCAL_SSJ, "ssj")));
    assert_eq!(ui.chat.catalog().nth(8), Some((16, "first")));
    assert!(ui.chat.cfg.tabs[0].shows("ssj") && !ui.chat.cfg.tabs[1].shows("ssj"));
    assert_ne!(ui.chat.selected & bit(LOCAL_SSJ), 0);
    {
        let local = g.fixture_local()?;
        let s = local.server.session_mut(local.id()).unwrap();
        assert_eq!(s.subscriptions() & bit(LOCAL_SSJ), 0);
        assert_ne!(s.subscriptions() & bit(16), 0);
        s.subscribe(1);
        local.server.channels = Channels::default();
        local.server.channels.lease("second")?;
    }
    ui.arrive(&mut g);
    ui.chat.sync(&mut g)?;
    let local = g.fixture_local()?;
    assert_eq!(ui.chat.catalog().nth(8), Some((16, "second")));
    assert_ne!(
        local.server.session(local.id()).unwrap().subscriptions() & bit(16),
        0
    );
    let geo = Geometry::chat([1280., 720.], Default::default());
    ui.chat.filters_open = true;
    let [x, y, ..] = geo.check(7);
    assert!(ui.chat.click(geo, [x + 1., y + 1.]));
    ui.chat.refresh(&mut g)?;
    assert_eq!(ui.chat.selected & bit(LOCAL_SSJ), 0);
    assert!(ui.chat.active().shows("system"));
    Ok(())
}
