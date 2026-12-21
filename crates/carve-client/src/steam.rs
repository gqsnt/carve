//! Steam is an optional profile credential. Loading a scene never opens
//! a browser and signing out never tears down an existing transport.
mod callback;
use crate::{config::Profile, lobby::Lobby, options::Options};
use anyhow::{Context, Result, ensure};
pub(crate) use callback::base;
use carve_net::auth::{self, Claim, IssuerPin as IssuerKey, Ticket};
use std::{
    fs,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread,
    time::{Duration, Instant},
};

const URL: &str = "https://auth.carve-rs.dev";
static PINNED: std::sync::LazyLock<[IssuerKey; 1]> = std::sync::LazyLock::new(|| {
    [IssuerKey::new(
        "carve-rs.dev",
        "k1",
        "5c6fb4cb348fdeabd7cb9fb4a42f05305d123b957a878c1b225ca36b8c8e2412",
    )]
});

impl crate::config::ClientConfig {
    pub(crate) fn issuer_keys(&self) -> &[IssuerKey] {
        self.auth
            .as_ref()
            .map_or(PINNED.as_slice(), |auth| auth.issuer_keys.as_slice())
    }
}

const AUD: &str = "carve";
const FILE: &str = "steam.ticket";
const POLL: Duration = Duration::from_millis(20);
const EXPIRED: &str = "Steam session expired — Sign in again";

impl Options {
    fn credential(&self) -> Result<Option<(Ticket, Claim)>> {
        let Some(path) = self.profile.data.auth_ticket.as_deref() else {
            return Ok(None);
        };
        let ticket = Ticket::load(&self.profile.resolve(path))
            .context("Saved sign-in unavailable — Sign in again")?;
        let claim = ticket.claim()?;
        let now = auth::now();
        ensure!(now < claim.exp, EXPIRED);
        // Preserve separate operator-provided non-Steam credentials.
        // Renaming a Steam ticket or changing the URL never changes trust.
        let keys = self.profile.data.issuer_keys();
        if path.file_name().is_some_and(|name| name == FILE)
            || claim.provider.as_str() == "steam"
            || PINNED.iter().any(|k| k.iss == claim.iss.as_str())
        {
            ticket.verify_issued_keys(keys, AUD, now)?;
        }
        Ok(Some((ticket, claim)))
    }

    pub fn ticket(&self) -> Result<Option<Ticket>> {
        match self.credential() {
            Ok(value) => Ok(value.map(|(ticket, _)| ticket)),
            Err(e) => {
                eprintln!("Guest mode: {e}");
                Ok(None)
            }
        }
    }

    pub(crate) fn connection_name(&self, ticket: Option<&Ticket>) -> Result<String> {
        match ticket {
            Some(t) => Ok(t.claim()?.display_name.to_string()),
            None => Ok(self.name.clone()),
        }
    }
}

struct Stop {
    cancelled: AtomicBool,
    deadline: Instant,
}
impl Stop {
    fn running(&self) -> bool {
        !self.cancelled.load(Ordering::Acquire) && Instant::now() < self.deadline
    }
}

// Staging happens on the worker. Only the current Lobby job can install
// a verified file. Dropping a late result (Cancel/close) discards the stage.
struct Stage {
    path: PathBuf,
    claim: Claim,
    ack: mpsc::Sender<bool>,
}
impl Drop for Stage {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}
impl Stage {
    fn save(dir: &Path, ticket: Ticket, claim: Claim, ack: mpsc::Sender<bool>) -> Result<Self> {
        let id = carve_sim::manifest::hex(claim.client_pubkey);
        let path = dir.join(format!(".steam-{id}.ticket"));
        ticket.save(&path)?;
        Ok(Self { path, claim, ack })
    }

    fn install(self, profile: &mut Profile) -> Result<Saving> {
        let dest = profile.resolve(Path::new(FILE));
        ensure!(
            !dest.is_symlink() && self.claim.exp > auth::now(),
            "Cannot install Steam ticket"
        );
        fs::rename(&self.path, &dest)?;
        let (receipt, saved) = mpsc::channel();
        let previous = profile.data.auth_ticket.clone();
        if let Err(e) = profile.update_with_receipt(
            |cfg| {
                cfg.auth_ticket = Some(FILE.into());
                Ok(())
            },
            Some(receipt),
        ) {
            let _ = fs::remove_file(dest);
            return Err(e);
        }
        Ok(Saving {
            stage: self,
            previous,
            saved,
        })
    }
}

// Until the coalescing writer confirms its atomic rename, Cancel can
// discard this ticket and the browser cannot report success.
struct Saving {
    stage: Stage,
    previous: Option<PathBuf>,
    saved: mpsc::Receiver<bool>,
}

struct Login {
    saving: Option<Saving>,
    rx: mpsc::Receiver<Result<Stage>>,
    stop: Arc<Stop>,
    worker: thread::Thread,
}
impl Login {
    fn start(
        profile: &Profile,
        launch: impl FnOnce(String) -> Result<()> + Send + 'static,
    ) -> Result<Self> {
        let path = profile
            .path
            .as_deref()
            .context("Steam sign-in requires a profile")?;
        let dir = path.parent().context("Missing profile folder")?.to_owned();
        let url = profile.data.auth_url.as_deref().unwrap_or(URL).to_owned();
        base(&url)?;
        let keys = profile.data.issuer_keys();
        IssuerKey::validate_set(keys)?;
        let keys = keys.to_vec();
        let stop = Arc::new(Stop {
            cancelled: AtomicBool::new(false),
            deadline: Instant::now() + Duration::from_secs(180),
        });
        let (tx, rx) = mpsc::channel();
        let token = stop.clone();
        let worker = thread::Builder::new()
            .name("carve-steam".into())
            .spawn(move || {
                if let Err(e) = callback::listen(&url, &keys, &dir, &token, launch, &tx) {
                    let _ = tx.send(Err(e));
                }
            })?;
        Ok(Self {
            saving: None,
            rx,
            stop,
            worker: worker.thread().clone(),
        })
    }

    fn poll(&mut self, profile: &mut Profile) -> Result<Option<Claim>> {
        ensure!(self.stop.running(), "Steam sign-in timed out");
        if self.saving.is_none() {
            let stage = match self.rx.try_recv() {
                Ok(stage) => stage?,
                Err(mpsc::TryRecvError::Empty) => return Ok(None),
                Err(mpsc::TryRecvError::Disconnected) => anyhow::bail!("Steam sign-in stopped"),
            };
            self.saving = Some(stage.install(profile)?);
        }
        let save = self.saving.as_ref().context("Missing Steam ticket")?;
        match save.saved.try_recv() {
            Ok(true) => {
                let _ = save.stage.ack.send(true);
                Ok(Some(save.stage.claim))
            }
            Err(mpsc::TryRecvError::Empty) => Ok(None),
            _ => anyhow::bail!("Could not save Steam sign-in to your profile"),
        }
    }

    fn cancel(&mut self, profile: &mut Profile) -> Result<()> {
        if let Some(save) = self.saving.take() {
            let removed = match fs::remove_file(profile.resolve(Path::new(FILE))) {
                Ok(()) => Ok(()),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
                Err(e) => Err(e),
            };
            profile.update(|c| {
                c.auth_ticket = save.previous;
                Ok(())
            })?;
            profile.flush();
            removed?;
        }
        Ok(())
    }
}
impl Drop for Login {
    fn drop(&mut self) {
        self.stop.cancelled.store(true, Ordering::Release);
        self.worker.unpark();
    }
}

#[derive(Default)]
pub(crate) struct Steam {
    login: Option<Login>,
    pub claim: Option<Claim>,
}
impl Steam {
    pub fn pending(&self) -> bool {
        self.login.is_some()
    }

    fn sign_out(&mut self, profile: &mut Profile) -> Result<()> {
        self.login = None;
        // Never unlink an operator-supplied ticket outside our managed slot.
        if profile.data.auth_ticket.as_deref() == Some(Path::new(FILE)) {
            match fs::remove_file(profile.resolve(Path::new(FILE))) {
                Ok(()) => (),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => (),
                Err(e) => return Err(e.into()),
            }
        }
        self.claim = None;
        profile.update(|c| {
            c.auth_ticket = None;
            Ok(())
        })?;
        profile.flush();
        Ok(())
    }
}

impl Lobby {
    pub(crate) fn load_steam(&mut self) {
        match self.options.credential() {
            Ok(Some((_, claim))) if claim.provider.as_str() == "steam" => {
                self.steam.claim = Some(claim)
            }
            Err(e) => {
                self.steam.claim = None;
                self.error(e);
            }
            _ => self.steam.claim = None,
        }
    }

    pub fn signing_in(&self) -> bool {
        self.steam.pending()
    }

    pub(crate) fn steam_action(&mut self) -> Result<()> {
        if let Some(mut login) = self.steam.login.take() {
            login.cancel(&mut self.options.profile)?;
            self.message("Steam sign-in cancelled");
        } else if self.steam.claim.is_some() {
            self.steam.sign_out(&mut self.options.profile)?;
            self.account_notice("Signed out");
        } else {
            self.steam.login = Some(Login::start(&self.options.profile, callback::open)?);
            self.note = None;
        }
        Ok(())
    }

    fn account_notice(&mut self, action: &str) {
        if self.live.current_hub {
            self.message(format!("{action} · Applies on next Hub connect"));
        } else {
            self.message(action);
        }
    }

    pub fn poll_steam(&mut self) -> bool {
        let mut changed = false;
        if let Some(claim) = self.steam.claim
            && auth::now() >= claim.exp
        {
            self.steam.claim = None;
            self.invalidate_geometry();
            self.error(EXPIRED);
            changed = true;
        }
        let Some(login) = &mut self.steam.login else {
            return changed;
        };
        let result = match login.poll(&mut self.options.profile) {
            Ok(None) => return changed,
            Ok(Some(claim)) => Ok(claim),
            Err(e) => login.cancel(&mut self.options.profile).and(Err(e)),
        };
        self.steam.login = None;
        self.invalidate_geometry();
        match result {
            Ok(claim) => {
                self.steam.claim = Some(claim);
                self.account_notice("Signed in with Steam");
            }
            Err(e) => self.error(e),
        }
        true
    }
}
