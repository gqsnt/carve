//! Exactly one foreground owner. Dialog transitions invalidate the previous
//! frame's hit table, even when the underlying Pause page stays in place.
use super::{Action, Intent, Lobby};
use crate::{
    link::Link,
    loading::{LoadFailure, LoadScope, Meter, Progress},
    options::MapIssue,
};
use carve_net::Text;
use std::{
    io::Write as _,
    process::{Command, Stdio},
    sync::mpsc::{self, Receiver, TryRecvError},
    time::Instant,
};

#[derive(Debug, PartialEq, Eq)]
pub enum Confirm {
    Room(Box<Intent>, crate::interface::ActionEpoch),
    Bindings,
    Checkpoints,
}

#[derive(Debug, Default)]
pub enum CopyState {
    #[default]
    Idle,
    Copying(Receiver<bool>),
    Copied,
    Logged,
}

#[derive(Debug)]
pub struct MapDetails {
    pub issue: MapIssue,
    pub expanded: bool,
    pub technical: String,
    pub scroll: Scroll,
    pub copy: CopyState,
}

impl MapDetails {
    fn new(issue: MapIssue) -> Self {
        use std::fmt::Write as _;
        let mut technical = format!("Map SHA-256\n{}\n", issue.expected);
        if let Some(collision) = &issue.supplement {
            let _ = writeln!(technical, "Collision SHA-256\n{collision}");
        }
        technical.push_str("Searched paths");
        for path in &issue.searched {
            technical.push('\n');
            technical.push_str(path);
        }
        Self {
            issue,
            expanded: false,
            technical,
            scroll: Scroll::default(),
            copy: CopyState::Idle,
        }
    }

    fn copy(&mut self) {
        if matches!(self.copy, CopyState::Copying(_)) {
            return;
        }
        let text = format!("{}.bsp\n{}", self.issue.map, self.technical);
        self.copy = CopyState::begin(text);
    }
}

impl CopyState {
    fn begin(text: String) -> Self {
        let (send, recv) = mpsc::sync_channel(1);
        let for_worker = text.clone();
        if std::thread::Builder::new()
            .name("carve-copy".into())
            .spawn(move || {
                let copied = clipboard(&for_worker);
                if !copied {
                    eprintln!("{for_worker}");
                }
                let _ = send.send(copied);
            })
            .is_ok()
        {
            CopyState::Copying(recv)
        } else {
            eprintln!("{text}");
            CopyState::Logged
        }
    }
}

pub(super) struct ShareRequest {
    address: std::net::SocketAddr,
    world: u32,
    tick: Option<u32>,
    prefix: String,
    sent: Instant,
    seen: Option<u32>,
}
impl ShareRequest {
    // A reply can provide a positive record number only. Even a malicious
    // Hub cannot supply the scheme, address, tick or free-form clipboard text.
    fn resolve(&self, event: &carve_net::ordered::Event) -> Option<Link> {
        if event.tone != carve_net::NoticeTone::Reply {
            return None;
        }
        let value = event.line.text.strip_prefix(&self.prefix)?;
        if !value.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        let id: i64 = value.parse().ok()?;
        (id > 0).then_some(Link {
            address: crate::link::Endpoint::Ip(self.address),
            route: crate::link::Route::Record {
                id,
                tick: self.tick,
            },
        })
    }
}

impl Lobby {
    pub fn copy_record(
        &mut self,
        game: &mut crate::game::Game,
        target: crate::link::Share,
    ) -> anyhow::Result<()> {
        use anyhow::{Context, ensure};
        let address = self
            .options
            .connect
            .context("Local replay has no Hub address")?;
        ensure!(game.server_info().is_some(), "Not connected");
        ensure!(
            !matches!(self.live.copying, CopyState::Copying(_)),
            "Clipboard is busy"
        );
        let mut seen = None;
        while let Some(event) = game.notice_after(seen) {
            seen = Some(event.line.id)
        }
        ensure!(
            game.enqueue(&format!("!top link {target}")),
            "Command queue is full"
        );
        self.live.share = Some(ShareRequest {
            address,
            world: game.view.world_epoch,
            tick: match target {
                crate::link::Share::Watch { tick, .. } => Some(tick),
                _ => None,
            },
            prefix: format!("Record link {target} #"),
            sent: Instant::now(),
            seen,
        });
        self.message("Requesting replay link…");
        Ok(())
    }

    pub fn poll_record(&mut self, game: &crate::game::Game) -> Option<&'static str> {
        if let CopyState::Copying(receiver) = &self.live.copying {
            let result = match receiver.try_recv() {
                Ok(true) => "Replay link copied",
                Ok(false) => "No clipboard available. Replay link printed to the log.",
                Err(TryRecvError::Disconnected) => "Clipboard unavailable",
                Err(TryRecvError::Empty) => return None,
            };
            self.live.copying = CopyState::Idle;
            return Some(result);
        }
        let request = self.live.share.as_mut()?;
        if request.sent.elapsed() >= std::time::Duration::from_secs(5)
            || request.world != game.view.world_epoch
            || self.options.connect != Some(request.address)
        {
            self.live.share = None;
            return Some("Replay link unavailable. Refresh and try again.");
        }
        while let Some(event) = game.notice_after(request.seen) {
            request.seen = Some(event.line.id);
            if let Some(link) = request.resolve(&event) {
                self.live.share = None;
                self.live.copying = CopyState::begin(link.to_string());
                break;
            }
        }
        None
    }
}

// Fixed executables and arguments. Only the child's stdin receives the text.
fn clipboard(text: &str) -> bool {
    let helpers: &[(&str, &[&str])] = if cfg!(target_os = "macos") {
        &[("pbcopy", &[])]
    } else if cfg!(windows) {
        &[("clip.exe", &[])]
    } else {
        &[("wl-copy", &[]), ("xclip", &["-selection", "clipboard"])]
    };
    helpers.iter().any(|(exe, args)| {
        let Ok(mut child) = Command::new(exe)
            .args(*args)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
        else {
            return false;
        };
        let written = child
            .stdin
            .take()
            .is_some_and(|mut pipe| pipe.write_all(text.as_bytes()).is_ok());
        child.wait().is_ok_and(|status| status.success()) && written
    })
}

#[derive(Debug)]
pub enum SystemDialog {
    Loading {
        scope: LoadScope,
        destination: Option<carve_net::world::Destination>,
        label: String,
        meter: Meter,
        committing: bool,
        cancelling: bool,
    },
    MapIssue(MapDetails),
    Invite {
        link: Link,
        endpoint: String,
        known: bool,
        active: bool,
        solo: bool,
        resume: bool,
    },
    Confirm(Confirm),
    Error {
        failure: LoadFailure,
        scroll: Scroll,
    },
}

#[derive(Debug, Default)]
pub struct Scroll {
    pub offset: usize,
    pub max: usize,
}
impl Scroll {
    pub fn move_by(&mut self, n: isize) {
        self.offset = self.offset.saturating_add_signed(n).min(self.max);
    }
}
impl SystemDialog {
    pub fn scroll(&mut self) -> Option<&mut Scroll> {
        match self {
            Self::MapIssue(d) if d.expanded => Some(&mut d.scroll),
            Self::Error { scroll, .. } => Some(scroll),
            _ => None,
        }
    }
    pub fn pending(&self) -> bool {
        matches!(
            self,
            Self::Loading { .. }
                | Self::MapIssue(MapDetails {
                    copy: CopyState::Copying(_),
                    ..
                })
        )
    }
}

impl Lobby {
    pub fn set_dialog(&mut self, dialog: Option<SystemDialog>) {
        self.invalidate_geometry();
        self.drag = None;
        self.last_click = None;
        self.dialog = dialog;
    }
    pub fn confirm(&mut self, kind: Confirm) {
        self.set_dialog(Some(SystemDialog::Confirm(kind)));
    }
    pub fn invitation(&mut self, link: Link, resume: bool) -> Intent {
        let known = link.address.literal().is_some_and(|addr| {
            self.favorite(addr) || self.options.profile.data.pinned_hubs.contains_key(&addr)
        });
        let active = self.has_session() || self.live.current_hub;
        if !active && known {
            return Intent::Link(link);
        }
        self.set_dialog(Some(SystemDialog::Invite {
            link,
            endpoint: link.address.to_string(),
            active,
            known,
            solo: self.live.solo(),
            resume: resume && self.has_session(),
        }));
        Intent::None
    }

    pub fn load_error(&mut self, error: anyhow::Error) {
        eprintln!("client  {error:#}");
        if let Some(issue) = error.downcast_ref::<MapIssue>() {
            self.set_dialog(Some(SystemDialog::MapIssue(MapDetails::new(issue.clone()))));
        } else {
            self.failure(LoadFailure::classify(&error));
        }
    }
    pub fn failure(&mut self, failure: LoadFailure) {
        self.set_dialog(
            (failure != LoadFailure::Cancelled).then_some(SystemDialog::Error {
                failure,
                scroll: Scroll::default(),
            }),
        );
    }
    pub fn loading(&mut self, scope: LoadScope, label: String) {
        self.note = None;
        self.open_console(false);
        self.set_dialog(Some(SystemDialog::Loading {
            scope,
            destination: None,
            label,
            meter: Meter::default(),
            committing: false,
            cancelling: false,
        }));
    }
    pub fn bind_transfer(&mut self, target: carve_net::world::Destination, label: &str) -> bool {
        if matches!(&self.dialog, Some(SystemDialog::Loading {
            destination: Some(d), cancelling: false, ..
        }) if *d == target)
        {
            return false;
        }
        self.loading(LoadScope::Transfer, label.into());
        if let Some(SystemDialog::Loading { destination, .. }) = &mut self.dialog {
            *destination = Some(target);
        }
        true
    }

    pub fn dismiss_transfer(&mut self) -> bool {
        if matches!(
            self.dialog,
            Some(SystemDialog::Loading {
                scope: LoadScope::Transfer,
                ..
            })
        ) {
            self.set_dialog(None);
            return true;
        }
        false
    }

    pub fn progress(&mut self, progress: Progress, locked: bool, now: Instant) -> bool {
        let Some(SystemDialog::Loading {
            meter,
            committing,
            cancelling: false,
            ..
        }) = &mut self.dialog
        else {
            return false;
        };
        let changed = locked && !*committing;
        *committing |= locked;
        meter.update(progress, now) || changed
    }

    pub(super) fn poll_copy(&mut self) -> bool {
        let Some(SystemDialog::MapIssue(d)) = &mut self.dialog else {
            return false;
        };
        let CopyState::Copying(recv) = &d.copy else {
            return false;
        };
        d.copy = match recv.try_recv() {
            Ok(true) => CopyState::Copied,
            Ok(false) => CopyState::Logged,
            Err(TryRecvError::Disconnected) => {
                eprintln!("{}.bsp\n{}", d.issue.map, d.technical);
                CopyState::Logged
            }
            Err(TryRecvError::Empty) => return false,
        };
        true
    }

    pub(super) fn dialog_action(&mut self, action: Action) -> anyhow::Result<Intent> {
        use SystemDialog::*;
        let yes = action == Action::Confirm(true);
        let back = matches!(action, Action::Back | Action::Confirm(false));
        let Some(d) = &mut self.dialog else {
            return Ok(Intent::None);
        };
        let intent = match d {
            Loading {
                scope,
                label,
                committing: false,
                cancelling,
                ..
            } if !*cancelling && back => {
                *cancelling = true;
                *label = if *scope == LoadScope::Transfer {
                    format!(
                        "Cancelling… · staying on {}",
                        self.live.map.as_deref().unwrap_or("Hub Lobby")
                    )
                } else {
                    "Cancelling…".into()
                };
                let cancel = Intent::CancelLoad(*scope);
                self.invalidate_geometry();
                return Ok(cancel);
            }
            MapIssue(details) if action == Action::Details => {
                details.expanded ^= true;
                details.scroll = Scroll::default();
                self.invalidate_geometry();
                return Ok(Intent::None);
            }
            MapIssue(details) if action == Action::CopyDetails && details.expanded => {
                details.copy();
                return Ok(Intent::None);
            }
            MapIssue(_) if yes => Intent::Retry,
            Error { failure, .. } if yes && failure.retryable() => Intent::Retry,
            Error { .. } if yes => Intent::None,
            Invite { link, .. } if yes => Intent::Link(*link),
            Invite { resume: true, .. } if back => Intent::Resume,
            Confirm(super::Confirm::Room(intent, _)) if yes => **intent,
            Confirm(super::Confirm::Checkpoints) if yes => {
                Intent::panel(Text::from("!clearsaves")?)
            }
            Confirm(super::Confirm::Bindings) if yes => {
                self.set_dialog(None);
                self.reset_keys()?;
                return Ok(Intent::None);
            }
            Loading { .. } => return Ok(Intent::None),
            _ if back => Intent::None,
            _ => return Ok(Intent::None),
        };
        self.set_dialog(None);
        if intent == Intent::Retry {
            self.rescan();
        }
        Ok(intent)
    }
}

#[cfg(test)]
mod tests;
