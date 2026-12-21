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
mod trust;
pub(crate) use trust::{OFFICIAL, Official};
mod writer;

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
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub fullbright: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub no_fog: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub slope_tint: bool,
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
            fullbright: false,
            no_fog: false,
            slope_tint: false,
            texture_limit: 1024,
        }
    }
}
mod hud;
mod ssj;
pub use ssj::{Ssj, SsjCommand, Trigger};
mod reticle;
pub use hud::*;
pub use reticle::*;

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct Mouse {
    pub cl_yawspeed: f32,
    pub sensitivity: f32,
    pub yaw: f32,
    pub pitch: f32,
}
impl From<&Bindings> for Mouse {
    fn from(b: &Bindings) -> Self {
        Self {
            sensitivity: b.sensitivity,
            yaw: b.yaw,
            cl_yawspeed: b.cl_yawspeed,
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

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ClientAuth {
    /// An explicit replacement for the bundled Steam issuer set.
    pub issuer_keys: Vec<carve_net::auth::IssuerPin>,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct ClientConfig {
    pub diagnostics: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub spectate_smooth: bool,
    pub name: String,
    pub game: Option<PathBuf>,
    pub maps_dir: Option<PathBuf>,
    #[serde(skip_serializing_if = "carve_server::MapRules::is_empty")]
    pub maps: carve_server::MapRules,
    pub database: PathBuf,
    pub cache: PathBuf,
    pub cache_enabled: bool,
    pub props_dir: Option<PathBuf>,
    pub auto_props: bool,
    pub steam_autodiscovery: bool,
    pub auth_url: Option<String>,
    pub auth_ticket: Option<PathBuf>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auth: Option<ClientAuth>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub pinned_hubs: BTreeMap<SocketAddr, Vec<String>>,
    pub fastdl: crate::fastdl::FastDl,
    pub video: Video,
    pub chat: crate::chat::Settings,
    #[serde(skip_serializing_if = "Ssj::is_default")]
    pub ssj: Ssj,
    pub audio: crate::volume::Volume,
    pub hud: HudSettings,
    pub mouse: Mouse,
    /// Written only by the Binds editor. An absent shortcut in an edited
    /// table is intentional, including after both HUD actions were cleared.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub hud_keys_edited: bool,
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
            diagnostics: false,
            spectate_smooth: false,
            game: None,
            maps_dir: None,
            maps: Default::default(),
            database: "carve.sqlite".into(),
            cache: "carve-cache".into(),
            cache_enabled: true,
            props_dir: None,
            auto_props: true,
            steam_autodiscovery: true,
            auth_url: None,
            auth_ticket: None,
            auth: None,
            pinned_hubs: BTreeMap::new(),
            fastdl: Default::default(),
            video: Video::default(),
            chat: Default::default(),
            ssj: Default::default(),
            audio: Default::default(),
            hud: HudSettings::default(),
            mouse: Mouse::default(),
            binds: None,
            hud_keys_edited: false,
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
        b.cl_yawspeed = self.mouse.cl_yawspeed;
        b.pitch = self.mouse.pitch;
        Ok(b)
    }

    pub fn validate(&self) -> Result<()> {
        carve_net::chat::name_key(&self.name)?;
        self.chat.validate()?;
        ensure!((1..=20).contains(&self.ssj.jump), "SSJ jump must be 1–20");
        self.validate_pins()?;
        carve_net::auth::IssuerPin::validate_set(self.issuer_keys())?;
        if let Some(url) = &self.auth_url {
            crate::steam::base(url)?;
        }
        self.maps.validate()?;
        self.hud.validate()?;
        ensure!(self.audio.valid(), "audio levels must be between 0 and 100");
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
                && self.mouse.cl_yawspeed.abs() <= 100_000.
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
    known_hubs: trust::Known,
    official_answers: trust::Answers,
    writer: Option<std::sync::Arc<writer::Writer>>,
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
// A table's Display only includes its direct values. Nested changes need a
// recursive comparison or edits to e.g. [hud.bhop] disappear on the next save.
fn same(a: &toml_edit::Item, b: &toml_edit::Item) -> bool {
    match (a.as_table(), b.as_table()) {
        (Some(t), Some(u)) => {
            t.len() == u.len() && t.iter().all(|(k, v)| u.get(k).is_some_and(|w| same(v, w)))
        }
        _ => a.to_string() == b.to_string(),
    }
}
// Keep annotations when a sparse Studio override returns to the preset.
// Read only TOML decoration, never parse a '#' out of a string value.
fn notes(key: &toml_edit::Key, item: &toml_edit::Item, out: &mut String) {
    let mut add = |decor: &toml_edit::Decor| {
        for s in [decor.prefix(), decor.suffix()]
            .into_iter()
            .flatten()
            .filter_map(|s| s.as_str())
        {
            if s.contains('#') {
                out.push_str(s.trim_start());
                if !out.ends_with('\n') {
                    out.push('\n');
                }
            }
        }
    };
    add(key.leaf_decor());
    if let Some(v) = item.as_value() {
        add(v.decor());
    }
    if let Some(t) = item.as_table() {
        add(t.decor());
        for (k, v) in t.iter() {
            if let Some(k) = t.key(k) {
                notes(k, v, out);
            }
        }
    }
}
fn patch(dst: &mut Table, old: &Table, new: &Table) {
    let mut comments = String::new();
    for (name, _) in old.iter() {
        if !new.contains_key(name)
            && let Some((key, value)) = dst.remove_entry(name)
        {
            notes(&key, &value, &mut comments);
        }
    }
    if !comments.is_empty() {
        let decor = dst.decor_mut();
        let existing = decor.prefix().and_then(|s| s.as_str()).unwrap_or_default();
        decor.set_prefix(format!("{existing}{comments}"));
    }
    for (key, next) in new.iter() {
        let before = old.get(key);
        if before.is_some_and(|v| same(v, next)) {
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
    // Rename only when an explicit preference change already warrants a
    // save. Keep both the preceding note and the value's inline comment.
    if let Some(audio) = doc.get_mut("audio").and_then(|v| v.as_table_mut())
        && let Some((old, value)) = audio.remove_entry("music")
    {
        let mut key = toml_edit::Key::new("ambient");
        *key.leaf_decor_mut() = old.leaf_decor().clone();
        *key.dotted_decor_mut() = old.dotted_decor().clone();
        audio.insert_formatted(&key, value);
    }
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

// Exclusive creation also protects previous imports and symlink targets.
fn backup(path: &Path, raw: &str) -> Result<PathBuf> {
    for i in 0..1000 {
        let mut file = path.as_os_str().to_os_string();
        file.push(".bak");
        if i > 0 {
            file.push(format!(".{i}"));
        }
        let file = PathBuf::from(file);
        let mut out = match OpenOptions::new().create_new(true).write(true).open(&file) {
            Ok(f) => f,
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e.into()),
        };
        out.set_permissions(path.metadata()?.permissions())?;
        out.write_all(raw.as_bytes())?;
        out.sync_all()?;
        return Ok(file);
    }
    anyhow::bail!("no free configuration backup name")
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
        Ok(Self {
            path,
            data,
            loaded,
            known_hubs: Default::default(),
            official_answers: Default::default(),
            writer: None,
        })
    }
    /// Native settings use the coalescing writer. Explicit CLI imports
    /// retain synchronous validation and backup before the loop starts.
    pub fn background(&mut self) -> Result<()> {
        if let Some(path) = &self.path
            && self.writer.is_none()
        {
            self.writer = Some(std::sync::Arc::new(writer::Writer::spawn(
                path.clone(),
                self.data.clone(),
                self.loaded,
            )?));
        }
        Ok(())
    }
    pub fn flush(&self) {
        if let Some(w) = &self.writer {
            w.flush();
        }
    }
    pub fn save_error(&self) -> Option<String> {
        self.writer.as_ref().and_then(|w| w.error())
    }
    pub fn resolve(&self, path: &Path) -> PathBuf {
        self.path
            .as_deref()
            .and_then(Path::parent)
            .map_or_else(|| path.to_owned(), |p| p.join(path))
    }
    pub fn update<T>(&mut self, f: impl FnOnce(&mut ClientConfig) -> Result<T>) -> Result<T> {
        self.update_with_receipt(f, None)
    }
    pub(crate) fn update_with_receipt<T>(
        &mut self,
        f: impl FnOnce(&mut ClientConfig) -> Result<T>,
        receipt: Option<std::sync::mpsc::Sender<bool>>,
    ) -> Result<T> {
        if let Some(writer) = &self.writer {
            let mut next = self.data.clone();
            let value = f(&mut next)?;
            next.validate()?;
            if self.data != next || !self.loaded || receipt.is_some() {
                writer.submit(next.clone(), receipt);
                self.data = next;
                self.loaded = true;
            }
            return Ok(value);
        }
        let value = self.apply(false, f)?;
        if let Some(tx) = receipt {
            let _ = tx.send(true);
        }
        Ok(value)
    }
    pub fn migrate<T>(&mut self, f: impl FnOnce(&mut ClientConfig) -> Result<T>) -> Result<T> {
        self.apply(true, f)
    }
    fn apply<T>(
        &mut self,
        importing: bool,
        f: impl FnOnce(&mut ClientConfig) -> Result<T>,
    ) -> Result<T> {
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
            if importing && path.try_exists()? {
                println!(
                    "Previous configuration saved to {}",
                    backup(path, &raw)?.display()
                );
            }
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
    fn issuer_pin_validation_is_explicit_and_absent_profiles_are_byte_stable() -> Result<()> {
        let raw = "# local settings\nname = 'Player'\n[video]\nwidth = 1280\n";
        let cfg: ClientConfig = toml::from_str(raw)?;
        cfg.validate()?;
        assert_eq!(cfg.issuer_keys()[0].kid, "k1");
        assert_eq!(
            cfg.issuer_keys()[0].pubkey_hex,
            "5c6fb4cb348fdeabd7cb9fb4a42f05305d123b957a878c1b225ca36b8c8e2412"
        );
        assert_eq!(encode(&cfg, raw, &cfg)?, raw);
        assert!(!toml::to_string_pretty(&cfg)?.contains("[auth"));
        let key = carve_net::auth::Issuer::generate()?.public_key();
        let entry = format!("{{iss='local', kid='k2', pubkey_hex='{key}'}}");
        let profile = |list: &str| format!("{raw}[auth]\nissuer_keys=[{list}]\n");
        let valid: ClientConfig = toml::from_str(&profile(&entry))?;
        valid.validate()?;
        assert_eq!(valid.issuer_keys().len(), 1);
        assert_eq!(valid.issuer_keys()[0].kid, "k2");
        assert_eq!(
            toml::from_str::<ClientConfig>(&encode(&cfg, raw, &valid)?)?,
            valid
        );
        for list in [
            String::new(),
            format!("{entry},{entry}"),
            entry.replace(&key, "abc"),
            entry.replace(&key, &"x".repeat(64)),
            entry.replace(&key, &"0".repeat(64)),
            entry.replace("local", "@local"),
            entry.replace("k2", "  "),
        ] {
            let config: ClientConfig = toml::from_str(&profile(&list))?;
            assert!(config.validate().is_err());
        }
        Ok(())
    }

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
    fn named_caps_round_trip_and_leave_default_maps_alone() -> Result<()> {
        let prefs: ClientConfig = toml::from_str("[maps.surf_fast]\nmax_velocity=10000")?;
        prefs.validate()?;
        let raw = encode(&ClientConfig::default(), "", &prefs)?;
        let reload = toml::from_str::<ClientConfig>(&raw)?;
        assert_eq!(reload, prefs);
        let defaults = carve_server::Rules::default();
        assert_eq!(
            reload.maps.resolve("surf_fast", &defaults)?.max_velocity,
            10000.
        );
        assert_eq!(
            reload.maps.resolve("surf_other", &defaults)?.max_velocity,
            3500.
        );
        Ok(())
    }

    #[test]
    fn independent_mode_defaults_and_file_round_trip() -> Result<()> {
        use carve_sim::Mode;
        let prefs: ClientConfig = toml::from_str(
            "[hud.bhop]\nshow_actions=true\nshow_sync=true\n[hud.surf]\nscale=1.25\n",
        )?;
        let a = prefs.hud.mode(Mode::Surf);
        let b = prefs.hud.mode(Mode::Bhop);
        assert!(!b.show_jumps && b.show_sync && b.show_actions);
        assert!(a.show_weapon && b.show_weapon);
        assert!(!a.show_jumps && !a.show_sync && !a.show_actions);
        assert_eq!(a.scale, 1.25);
        assert_eq!(b.scale, 1.);
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/tests");
        std::fs::create_dir_all(&dir)?;
        let file = dir.join(format!(
            "mode-hud-{}-{}.toml",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)?
                .as_nanos()
        ));
        let mut p = Profile::load(Some(file.clone()), false)?;
        p.update(|d| {
            *d = prefs;
            Ok(())
        })?;
        let saved = std::fs::read_to_string(&file)?;
        assert!(saved.contains("[hud.bhop]") && saved.contains("[hud.surf]"));
        p.update(|d| {
            d.hud.bhop.show_sync = false;
            d.audio.master = 41;
            d.audio.wind = 21;
            d.audio.peers = 22;
            d.hud.surf.speed_delta_color = false;
            d.hud.bhop.show_weapon = false;
            Ok(())
        })?;
        let copy = Profile::load(Some(file), true)?;
        assert_eq!(copy.data, p.data);
        Ok(())
    }
    #[test]
    fn presets_keep_sparse_overrides_and_studio_annotations() -> Result<()> {
        for preset in ["flow", "standard", "telemetry"] {
            let raw = format!(
                "[hud]\npreset='{preset}'\n[hud.bhop]\n# camera\nshow_weapon=false # prefer quiet\n[hud.surf]\nscale=1.05\n"
            );
            let old: ClientConfig = toml::from_str(&raw)?;
            let settings = old.hud;
            assert!(!settings.bhop.compact_progress);
            assert!(settings.bhop.show_widgets);
            assert!(!settings.bhop.show_actions && !settings.bhop.show_turn);
            assert!(!settings.bhop.show_vz);
            assert!(!settings.surf.show_vz);
            let mut next = old.clone();
            next.hud.bhop.show_weapon = true;
            next.hud.surf.layout.timer.percent = 130;
            let saved = encode(&old, &raw, &next)?;
            assert_eq!(toml::from_str::<ClientConfig>(&saved)?, next);
            for comment in ["# camera", "# prefer quiet"] {
                assert!(saved.contains(comment), "{saved}");
            }
            assert!(saved.contains("layout.timer") && !saved.contains("layout.movement"));
            assert!(!saved.contains("show_weapon") && !saved.contains("ssj_rows"));
        }
        Ok(())
    }

    #[test]
    fn retired_hud_fields_are_ignored_and_owner_profile_loads() -> Result<()> {
        let retired = r#"
[hud]
show_ssj = true
show_strafetrainer = true
show_group = true
[hud.ssj]
gain = [55.0,55.0,70.0]
sync = [nan,55.0,70.0]
cadence = "first6_every6"
echo_chat = true
[hud.bhop]
ssj_rows = 7
show_efficiency = true
show_ssj = true
show_strafetrainer = false
show_group = false
[hud.watch.surf]
show_strafetrainer = true
show_crosshair = true
show_finish = true
show_standings = true
show_scrub = true
show_saves = true
show_keypresses = true
[hud.watch.surf.layout]
sync = { percent = 300 }
keys = { x = 2000 }
stats = { y = 2000 }
saves = { x = -2000 }
crosshair = { percent = 0 }
finish = { x = 2000 }
standings = { y = -2000 }
scrub = { percent = 300 }
[hud.surf.layout.ssj]
x = 800
[hud.bhop.layout.trainer]
percent = 400
[hud.watch.surf.layout.group]
y = 120
"#;
        let old: ClientConfig = toml::from_str(retired)?;
        old.validate()?;
        assert_eq!(old.hud, HudSettings::default());
        assert!(toml::from_str::<ClientConfig>("[hud.bhop]\nshow_keypress=true").is_err());
        assert!(toml::from_str::<ClientConfig>("[hud.watch.surf.layout]\nstagee={}").is_err());
        let kept: ClientConfig = toml::from_str("[hud.bhop.layout.sync]\nx=52")?;
        assert_eq!(kept.hud.bhop.layout.sync.x, 52);
        let serialized = toml::to_string(&old.hud)?;
        for key in ["ssj", "strafetrainer", "show_group"] {
            assert!(!serialized.contains(key));
        }
        if let Some(path) = std::env::var_os("CARVE_OWNER_PROFILE_COPY") {
            use crate::input::Key;
            use winit::keyboard::KeyCode::*;
            let profile = Profile::load(Some(path.into()), true)?;
            profile.data.validate()?;
            let round: ClientConfig = toml::from_str(&toml::to_string(&profile.data)?)?;
            assert_eq!(round, profile.data);
            assert_eq!(
                toml::Table::try_from(round.hud.options)?["cadence_ms"].as_integer(),
                Some(50)
            );
            assert!(round.hud.spectate_surf.show_vz);
            let binds = round.bindings()?;
            assert_eq!(binds.pairs(), profile.data.bindings()?.pairs());
            for (key, action) in [
                (KeyE, "+forward"),
                (KeyS, "+moveleft"),
                (KeyD, "+back"),
                (KeyF, "+moveright"),
                (Tab, "+showscores"),
            ] {
                assert_eq!(binds.action(Key::code(key)), Some(action));
            }
            println!(
                "owner profile copy loaded and round-tripped, ESDF, Tab, Surf watch vz, cadence=50ms"
            );
        }
        Ok(())
    }

    #[test]
    fn hud_cadence_defaults_and_legacy_timer_steps_are_compatible() -> Result<()> {
        for line in [
            "",
            "cadence_ms = 10",
            "cadence_ms = 50",
            "cadence_ms = 100",
            "timer_step_ms = 10",
            "timer_step_ms = 50",
            "timer_step_ms = 100",
        ] {
            let options: HudOptions = toml::from_str(line)?;
            assert_eq!(
                toml::Table::try_from(options)?["cadence_ms"].as_integer(),
                Some(50)
            );
            let raw = format!("[hud]\n{line}\n");
            let cfg: ClientConfig = toml::from_str(&raw)?;
            cfg.validate()?;
            assert_eq!(cfg.hud.options, options);
            assert_eq!(encode(&cfg, &raw, &cfg)?, raw);
            let mut next = cfg.clone();
            next.hud.bhop.show_vz = true;
            let round: ClientConfig = toml::from_str(&encode(&cfg, &raw, &next)?)?;
            assert_eq!(round, next);
        }
        Ok(())
    }

    #[test]
    fn normal_and_full_across_all_modes_and_legacy_presets() -> Result<()> {
        use carve_sim::Mode::*;
        for preset in [Preset::Flow, Preset::Standard, Preset::Telemetry] {
            let hud = HudSettings::preset(preset);
            for mode in [Surf, Bhop] {
                for (watch, normal) in [(false, hud.mode(mode)), (true, hud.watch(mode))] {
                    assert_eq!(normal, ModeHud::normal(mode, watch));
                    for (full, m) in [(false, normal), (true, normal.full(mode, watch))] {
                        assert!(
                            m.show_timer
                                && m.show_speed
                                && m.show_split
                                && m.show_state
                                && m.show_chat
                        );
                        assert_eq!((m.show_vz, m.show_actions, m.show_turn), (full, full, full));
                        assert!(!m.show_jumps);
                        assert_eq!(m.show_sync, mode == Bhop && (watch || full));
                        assert_eq!(m.show_stage, watch);
                        assert_eq!(m.show_context, watch);
                        assert_eq!(m.show_weapon, !watch);
                        assert_eq!(m.show_widgets, !watch);
                        assert_eq!(m.compact_progress, !watch && full);
                    }
                    let custom = ModeHud {
                        show_jumps: true,
                        show_sync: true,
                        scale: 1.25,
                        show_timer: false,
                        ..normal
                    };
                    let full = custom.full(mode, watch);
                    assert!(full.show_jumps && full.show_sync && !full.show_timer);
                    assert_eq!(full.scale, 1.25);
                }
            }
            assert!(!toml::to_string(&hud)?.contains("watch"));
        }
        let raw = "[hud]\npreset='telemetry'\n[hud.surf]\nshow_vz=true # explicit\n[hud.bhop]\nshow_sync=false\n";
        let old: ClientConfig = toml::from_str(raw)?;
        assert!(old.hud.surf.show_vz);
        assert_eq!(old.hud.spectate_bhop, ModeHud::normal(Bhop, true));
        let mut next = old.clone();
        next.hud.spectate_bhop.show_sync = false;
        next.hud.spectate_bhop.show_stage = false;
        next.hud.spectate_bhop.layout.stage.x = 34;
        next.hud.spectate_surf.show_vz = true;
        let saved = encode(&old, raw, &next)?;
        assert!(saved.contains("[hud.watch.surf]") && saved.contains("[hud.watch.bhop]"));
        assert!(saved.contains("[hud.watch.bhop.layout.stage]") && !saved.contains("layout.timer"));
        assert!(saved.contains("show_vz=true # explicit"));
        assert_eq!(toml::from_str::<ClientConfig>(&saved)?, next);
        let reset = encode(&next, &saved, &old)?;
        assert!(!reset.contains("watch"));
        assert_eq!(toml::from_str::<ClientConfig>(&reset)?, old);
        Ok(())
    }

    #[test]
    fn supply_hud_shortcuts_only_when_missing_and_free() -> Result<()> {
        use crate::input::Key;
        use winit::keyboard::KeyCode::*;
        for (binding, v, cycle, studio) in [
            ("w='+forward'", None, Some("hudview"), Some("hudstudio")),
            ("v='+use'", Some("+use"), Some("hudview"), Some("hudstudio")),
            ("x='watchview'", None, None, Some("hudstudio")),
            (
                "'ctrl+v'='+use'\n'ctrl+f7'='!r'",
                None,
                Some("+use"),
                Some("!r"),
            ),
            ("v='watchview'\nx='hudstudio'", Some("hudview"), None, None),
        ] {
            let raw = format!("[binds]\n{binding}\n");
            let cfg: ClientConfig = toml::from_str(&raw)?;
            let mut keys = cfg.bindings()?;
            keys.default_hud_keys();
            assert_eq!(keys.action(Key::code(KeyV)), v);
            assert_eq!(keys.action(Key::code(KeyV).chord(1)), cycle);
            assert_eq!(keys.action(Key::code(F7).chord(1)), studio);
        }
        Ok(())
    }

    #[test]
    fn owner_profile_round_trip_without_opening_a_writer() -> Result<()> {
        let Some(path) = std::env::var_os("CARVE_OWNER_PROFILE") else {
            return Ok(());
        };
        let raw = fs::read_to_string(path)?;
        let config: ClientConfig = toml::from_str(&raw)?;
        config.validate()?;
        let mut keys = config.bindings()?;
        keys.default_hud_keys();
        let pairs = keys.pairs();
        for (name, cmd) in [
            ("space", "+jump"),
            ("mwheelup", "+jump"),
            ("mwheeldown", "+use"),
            ("ctrl+v", "hudview"),
            ("ctrl+f7", "hudstudio"),
        ] {
            assert_eq!(pairs.get(name).map(String::as_str), Some(cmd));
        }
        assert_eq!(
            toml::from_str::<ClientConfig>(&toml::to_string(&config)?)?,
            config
        );
        assert_eq!(encode(&config, &raw, &config)?, raw);
        Ok(())
    }

    #[test]
    fn legacy_055_profile_upgrades_record_and_rival_binds() -> Result<()> {
        use crate::input::Key;
        use winit::keyboard::KeyCode::*;
        let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/tests")
            .join(format!("legacy-055-{}", std::process::id()));
        fs::create_dir_all(&dir)?;
        let file = dir.join("client.toml");
        let raw = "# v0.5.5\n[binds]\nf1='!pb'\nf2='sm_pb'\nf3='!rival'\nw='+forward'\n";
        fs::write(&file, raw)?;
        let mut profile = Profile::load(Some(file.clone()), true)?;
        let binds = profile.data.bindings()?;
        for (key, cmd) in [
            (F1, "!pr"),
            (F2, "!pr"),
            (F3, "!ghost next"),
            (KeyW, "+forward"),
        ] {
            assert_eq!(binds.action(Key::code(key)), Some(cmd));
        }
        assert_eq!(fs::read_to_string(&file)?, raw);
        profile.update(|data| {
            data.binds = Some(binds.pairs());
            Ok(())
        })?;
        let saved = fs::read_to_string(&file)?;
        assert!(saved.contains("!ghost next") && saved.contains("!pr"));
        assert!(!saved.contains("!pb") && !saved.contains("sm_pb") && !saved.contains("!rival"));
        fs::remove_file(file)?;
        fs::remove_dir(dir)?;
        Ok(())
    }

    #[test]
    fn legacy_046_profile_round_trips_without_losing_binds_or_audio() -> Result<()> {
        let raw = r#"# custom setup
[mouse]
sensitivity = 1.75 # low
[binds]
space = "+jump"
mwheeldown = "+jump"
1 = "slot1"
[hud.bhop]
show_keypresses = true # keys
show_sync = false
[hud.surf.layout.movement]
x = 15
percent = 115
[audio]
master = 80
footsteps = 0
movement = 42
# local tracks
music = 12 # ambience
"#;
        let old: ClientConfig = toml::from_str(raw)?;
        old.validate()?;
        assert_eq!(old.audio.ambient, 12);
        assert!(!old.hud.bhop.show_actions && !old.hud.bhop.show_sync);
        assert_eq!(old.hud.surf.layout.movement.percent, 115);
        assert_eq!(old.hud.options.preset, Preset::Flow);
        let mut next = old.clone();
        next.audio.ambient = 33;
        next.hud.bhop.show_widgets = false;
        let saved = encode(&old, raw, &next)?;
        assert!(!saved.contains("music ="));
        for text in [
            "# custom setup",
            "# low",
            "# keys",
            "# local tracks",
            "ambient = 33 # ambience",
        ] {
            assert!(saved.contains(text), "{saved}");
        }
        let round: ClientConfig = toml::from_str(&saved)?;
        assert_eq!(round, next);
        assert_eq!(round.bindings()?.pairs(), old.bindings()?.pairs());
        assert_eq!(round.mouse.sensitivity, 1.75);
        assert_eq!(round.audio.footsteps, Some(0));
        assert_eq!(round.audio.movement, 42);
        assert_eq!(round.audio.weapons, 40);
        assert_eq!(round.audio.ui, 35);
        Ok(())
    }

    #[test]
    fn bad_preferences_are_rejected() {
        for s in [
            "name=''",
            "[audio]\nmaster=101",
            "[audio]\nweapons=101",
            "[audio]\nmusic=101",
            "[audio]\nfootsteps=101",
            "[audio]\nmute_mask=256",
            "[audio]\nmovement_preset='other'",
            "[hud.watch]\nbhop=1",
            "[hud.watch]\nfull=true",
            "[hud.watch.surf]\nshow_scub=true",
            "[hud.watch.bhop.layout.stage]\npercent=201",
            "[hud]\ntimer_step_ms=15",
            "[hud]\naccel=[8.0,9.0,30.0]",
            "[hud]\naccel=[8.0,3.0,inf]",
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
