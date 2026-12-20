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
    Room(Box<Intent>, u64),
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
        let (send, recv) = mpsc::sync_channel(1);
        self.copy = if std::thread::Builder::new()
            .name("carve-copy".into())
            .spawn(move || {
                let copied = clipboard(&text);
                if !copied {
                    eprintln!("{text}");
                }
                let _ = send.send(copied);
            })
            .is_ok()
        {
            CopyState::Copying(recv)
        } else {
            eprintln!("{}.bsp\n{}", self.issue.map, self.technical);
            CopyState::Logged
        };
    }
}

// Fixed executables and arguments. Only the child's stdin receives map data.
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
        self.hits.clear();
        self.hover = None;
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
                self.hits.clear();
                self.hover = None;
                return Ok(Intent::CancelLoad(*scope));
            }
            MapIssue(details) if action == Action::Details => {
                details.expanded ^= true;
                details.scroll = Scroll::default();
                self.hits.clear();
                self.hover = None;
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
                Intent::Panel(Text::from("!clearsaves")?)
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
