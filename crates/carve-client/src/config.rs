//! Only explicit imports and user preference changes write this file.
//! Commands, map state and one-shot launch overrides stay out of preferences.
use crate::input::Bindings;
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    fs::{self, File, OpenOptions},
    io::{Read, Write},
    net::SocketAddr,
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
};
use toml_edit::{DocumentMut, Table};

pub const FAVORITES: usize = 128;
pub const RECENT: usize = 16;
const LIMIT: usize = 512 * 1024;

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct Video {
    pub width: u32,
    pub height: u32,
    pub fullscreen: bool,
    pub vsync: bool,
    pub fps: u32,
    pub fov: f32,
    pub exposure: f32,
    pub shaded: bool,
    pub texture_limit: u32,
}

impl Default for Video {
    fn default() -> Self {
        Self {
            width: 1600,
            height: 900,
            fullscreen: false,
            vsync: false,
            fps: 360,
            fov: 90.,
            exposure: 2.,
            shaded: false,
            texture_limit: 1024,
        }
    }
}
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct HudSettings {
    pub enabled: bool,
    pub stats: bool,
    pub zones: bool,
    pub crosshair: bool,
}
impl Default for HudSettings {
    fn default() -> Self {
        Self {
            enabled: true,
            stats: false,
            zones: false,
            crosshair: true,
        }
    }
}
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct Mouse {
    pub sensitivity: f32,
    pub yaw: f32,
    pub pitch: f32,
}
impl From<&Bindings> for Mouse {
    fn from(b: &Bindings) -> Self {
        Self {
            sensitivity: b.sensitivity,
            yaw: b.yaw,
            pitch: b.pitch,
        }
    }
}
impl Default for Mouse {
    fn default() -> Self {
        Self::from(&Bindings::default())
    }
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Endpoint {
    pub address: SocketAddr,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub name: String,
}

impl Endpoint {
    pub fn validate(&self) -> Result<()> {
        ensure!(
            self.address.port() != 0
                && !self.address.ip().is_unspecified()
                && !self.address.ip().is_multicast()
                && !matches!(self.address.ip(), std::net::IpAddr::V4(v) if v.is_broadcast()),
            "Enter one server IP and port"
        );
        ensure!(
            self.name.len() <= 80 && !self.name.chars().any(char::is_control),
            "invalid server label"
        );
        Ok(())
    }
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct ClientConfig {
    pub name: String,
    pub game: Option<PathBuf>,
    pub maps_dir: Option<PathBuf>,
    pub database: PathBuf,
    pub cache: PathBuf,
    pub cache_enabled: bool,
    pub props_dir: Option<PathBuf>,
    pub auto_props: bool,
    pub video: Video,
    pub hud: HudSettings,
    pub mouse: Mouse,
    /// When present, a full table including alternate keys for one action.
    pub binds: Option<BTreeMap<String, String>>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub favorites: Vec<Endpoint>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub recent: Vec<Endpoint>,
}

impl Default for ClientConfig {
    fn default() -> Self {
        Self {
            name: "runner".into(),
            game: None,
            maps_dir: None,
            database: "carve.sqlite".into(),
            cache: "carve-cache".into(),
            cache_enabled: true,
            props_dir: None,
            auto_props: true,
            video: Video::default(),
            hud: HudSettings::default(),
            mouse: Mouse::default(),
            binds: None,
            favorites: vec![],
            recent: vec![],
        }
    }
}

impl ClientConfig {
    pub fn bindings(&self) -> Result<Bindings> {
        let mut b = Bindings::default();
        if let Some(table) = &self.binds {
            b.set_pairs(table)?;
        }
        b.sensitivity = self.mouse.sensitivity;
        b.yaw = self.mouse.yaw;
        b.pitch = self.mouse.pitch;
        Ok(b)
    }

    pub fn validate(&self) -> Result<()> {
        ensure!(
            !self.name.is_empty()
                && self.name.trim() == self.name
                && self.name.len() <= 48
                && !self.name.chars().any(char::is_control),
            "invalid player name"
        );
        let v = &self.video;
        ensure!(
            (320..=8192).contains(&v.width)
                && (180..=8192).contains(&v.height)
                && v.width * v.height <= 32 * 1024 * 1024,
            "unsupported size"
        );
        ensure!(
            (30.0..=150.).contains(&v.fov)
                && (0.1..=16.).contains(&v.exposure)
                && (64..=4096).contains(&v.texture_limit)
                && v.fps <= 4000,
            "video settings outside range"
        );
        ensure!(
            (0.001..=100.).contains(&self.mouse.sensitivity)
                && [self.mouse.yaw, self.mouse.pitch]
                    .iter()
                    .all(|v| (0.00001..=1.).contains(&v.abs())),
            "invalid mouse settings"
        );
        self.bindings()?;
        ensure!(
            self.favorites.len() <= FAVORITES && self.recent.len() <= RECENT,
            "too many saved servers"
        );
        for list in [&self.favorites, &self.recent] {
            for (i, s) in list.iter().enumerate() {
                s.validate()?;
                ensure!(
                    !list[..i].iter().any(|a| a.address == s.address),
                    "duplicate address {}",
                    s.address
                );
            }
        }
        for path in [&self.database, &self.cache]
            .into_iter()
            .chain(self.game.iter())
            .chain(self.maps_dir.iter())
            .chain(self.props_dir.iter())
        {
            ensure!(!path.as_os_str().is_empty(), "empty path in client config");
        }
        Ok(())
    }
    pub fn remember(&mut self, entry: Endpoint) {
        self.recent.retain(|v| v.address != entry.address);
        self.recent.insert(0, entry);
        self.recent.truncate(RECENT);
    }
    pub fn toggle_favorite(&mut self, entry: Endpoint) -> Result<bool> {
        if let Some(i) = self
            .favorites
            .iter()
            .position(|v| v.address == entry.address)
        {
            self.favorites.remove(i);
            return Ok(false);
        }
        ensure!(
            self.favorites.len() < FAVORITES,
            "Remove a favorite to add another"
        );
        entry.validate()?;
        self.favorites.push(entry);
        Ok(true)
    }
}

#[derive(Clone, Debug)]
pub struct Profile {
    pub path: Option<PathBuf>,
    pub data: ClientConfig,
    pub loaded: bool,
}

fn read(path: &Path) -> Result<(ClientConfig, String)> {
    let mut raw = String::new();
    File::open(path)?
        .take((LIMIT + 1) as u64)
        .read_to_string(&mut raw)?;
    ensure!(raw.len() <= LIMIT, "client config exceeds 512 KiB");
    let prefs: ClientConfig = toml::from_str(&raw)?;
    prefs.validate()?;
    Ok((prefs, raw))
}

/// Only update changed preferences, retaining comments and the spelling of
/// unmodified paths. An unrelated foreground CLI flag cannot leak into a save.
fn patch(dst: &mut Table, old: &Table, new: &Table) {
    for (name, _) in old.iter() {
        if !new.contains_key(name) {
            dst.remove(name);
        }
    }
    for (key, next) in new.iter() {
        let before = old.get(key);
        if before.is_some_and(|v| v.to_string() == next.to_string()) {
            continue;
        }
        if let Some(now) = dst.get_mut(key) {
            if let (Some(a), Some(b), Some(c)) = (
                now.as_table_mut(),
                before.and_then(|v| v.as_table()),
                next.as_table(),
            ) {
                patch(a, b, c);
                continue;
            }
            if let (Some(a), Some(b)) = (now.as_value_mut(), next.as_value()) {
                let decor = a.decor().clone();
                *a = b.clone();
                *a.decor_mut() = decor;
                continue;
            }
        }
        dst.insert(key, next.clone());
    }
}

fn encode(old: &ClientConfig, raw: &str, new: &ClientConfig) -> Result<String> {
    let text = toml::to_string_pretty(new)?;
    if raw.is_empty() {
        return Ok(text);
    }
    let mut doc = raw.parse::<DocumentMut>()?;
    let before = toml::to_string_pretty(old)?.parse::<DocumentMut>()?;
    let next = text.parse::<DocumentMut>()?;
    patch(doc.as_table_mut(), before.as_table(), next.as_table());
    Ok(doc.to_string())
}

fn replace(path: &Path, text: &str) -> Result<()> {
    static SERIAL: AtomicU64 = AtomicU64::new(0);
    ensure!(
        path.extension()
            .is_some_and(|s| s.eq_ignore_ascii_case("toml")),
        "choose a .toml config"
    );
    ensure!(!path.is_symlink(), "cannot replace a linked config");
    let id = SERIAL.fetch_add(1, Ordering::Relaxed);
    let temp = path.with_extension(format!("toml.{}.{id}.part", std::process::id()));
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&temp)?;
    let result = (|| -> Result<()> {
        if let Ok(meta) = path.metadata() {
            file.set_permissions(meta.permissions())?;
        }
        file.write_all(text.as_bytes())?;
        file.sync_all()?;
        drop(file);
        fs::rename(&temp, path)?;
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(temp);
    }
    result
}

impl Profile {
    pub fn load(path: Option<PathBuf>, required: bool) -> Result<Self> {
        let mut data = ClientConfig::default();
        let mut loaded = false;
        if let Some(file) = &path
            && (required || file.try_exists()?)
        {
            (data, _) = read(file).with_context(|| file.display().to_string())?;
            loaded = true;
        }
        Ok(Self { path, data, loaded })
    }
    pub fn resolve(&self, path: &Path) -> PathBuf {
        self.path
            .as_deref()
            .and_then(Path::parent)
            .map_or_else(|| path.to_owned(), |p| p.join(path))
    }
    pub fn update<T>(&mut self, f: impl FnOnce(&mut ClientConfig) -> Result<T>) -> Result<T> {
        let (old, raw) = if let Some(path) = &self.path
            && (self.loaded || path.try_exists()?)
        {
            read(path).with_context(|| path.display().to_string())?
        } else {
            (self.data.clone(), String::new())
        };
        let mut data = old.clone();
        let value = f(&mut data)?;
        data.validate()?;
        if let Some(path) = &self.path
            && (old != data || !self.loaded)
        {
            let text = encode(&old, &raw, &data)?;
            ensure!(
                text.len() <= LIMIT && toml::from_str::<ClientConfig>(&text)? == data,
                "settings did not round-trip"
            );
            replace(path, &text).with_context(|| format!("saving {}", path.display()))?;
            self.loaded = true;
        }
        self.data = data;
        Ok(value)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn import_keeps_aliases_duplicate_jump_and_manual_comments() -> Result<()> {
        let raw = "# Personal setup\nname = 'air'\n[mouse]\nsensitivity = 2.0 # DPI\n";
        let old: ClientConfig = toml::from_str(raw)?;
        let mut data = old.clone();
        let mut b = Bindings::default();
        b.import("unbindall\nbind SPACE +jump\nbind MWHEELUP +jump\nbind F10 sm_telenext\nbind F10 \"quit prompt\"\nbind f +moveright\nsensitivity 1.25")?;
        data.binds = Some(b.pairs());
        data.mouse = Mouse::from(&b);
        let text = encode(&old, raw, &data)?;
        assert!(text.contains("# Personal setup") && text.contains("# DPI"));
        let saved: ClientConfig = toml::from_str(&text)?;
        assert_eq!(saved.bindings()?.labels()[4], "SPACE");
        assert_eq!(saved.bindings()?.pairs(), b.pairs());
        assert_eq!(saved, data);
        Ok(())
    }
    #[test]
    fn history_and_favorites_round_trip_ipv6_and_deduplicate() -> Result<()> {
        let mut data = ClientConfig::default();
        for n in 1..=20 {
            let row = Endpoint {
                address: format!("[::1]:{n}").parse()?,
                name: format!("Server {n}"),
            };
            data.remember(row.clone());
            assert!(data.toggle_favorite(row)?);
        }
        let newest = data.favorites[19].clone();
        data.remember(newest.clone());
        assert!(!data.toggle_favorite(newest)?);
        assert_eq!(data.recent.len(), 16);
        assert_eq!(data.recent[0].address.port(), 20);
        assert_eq!(data.favorites.len(), 19);
        data.validate()?;
        let text = encode(&ClientConfig::default(), "", &data)?;
        assert!(text.contains("[[favorites]]") && text.contains("[[recent]]"));
        assert_eq!(toml::from_str::<ClientConfig>(&text)?, data);
        Ok(())
    }
    #[test]
    fn bad_preferences_are_rejected() {
        for s in [
            "name=''",
            "[mouse]\npitch=0",
            "[mouse]\nsensitivity=nan",
            "[binds]\ne='+forward; exec'",
            "[binds]\ne='+forward'\nE='+back'",
            "[[favorites]]\naddress='127.0.0.1:0'",
            "[video]\nfps_max=0",
        ] {
            let config = toml::from_str::<ClientConfig>(s);
            assert!(
                config.is_err() || config.unwrap().validate().is_err(),
                "{s}"
            );
        }
    }
}
