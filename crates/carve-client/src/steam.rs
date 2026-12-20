//! Steam is an optional profile credential. Loading a scene never opens
//! a browser and signing out never tears down an existing transport.
mod callback;
use crate::{config::Profile, lobby::Lobby, options::Options};
use anyhow::{Context, Result, ensure};
pub(crate) use callback::base;
use carve_net::auth::{self, Claim, Ticket};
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
const PIN: &str = "5c6fb4cb348fdeabd7cb9fb4a42f05305d123b957a878c1b225ca36b8c8e2412";
const ISS: &str = "carve-rs.dev";
const KID: &str = "k1";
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
        if path == Path::new(FILE) || claim.iss.as_str() == ISS {
            ticket.verify_issued(PIN, ISS, KID, AUD, now)?;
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

    fn install(self, profile: &mut Profile) -> Result<Claim> {
        let dest = profile.resolve(Path::new(FILE));
        ensure!(
            !dest.is_symlink() && self.claim.exp > auth::now(),
            "Cannot install Steam ticket"
        );
        fs::rename(&self.path, &dest)?;
        if let Err(e) = profile.update(|cfg| {
            cfg.auth_ticket = Some(FILE.into());
            Ok(())
        }) {
            let _ = fs::remove_file(dest);
            return Err(e);
        }
        profile.flush();
        let _ = self.ack.send(true);
        Ok(self.claim)
    }
}

struct Login {
    rx: mpsc::Receiver<Result<Stage>>,
    stop: Arc<Stop>,
    worker: thread::Thread,
}
impl Login {
    fn start(
        profile: &Profile,
        issuer: String,
        launch: impl FnOnce(String) -> Result<()> + Send + 'static,
    ) -> Result<Self> {
        let path = profile
            .path
            .as_deref()
            .context("Steam sign-in requires a profile")?;
        let dir = path.parent().context("Missing profile folder")?.to_owned();
        let url = profile.data.auth_url.as_deref().unwrap_or(URL).to_owned();
        base(&url)?;
        let stop = Arc::new(Stop {
            cancelled: AtomicBool::new(false),
            deadline: Instant::now() + Duration::from_secs(180),
        });
        let (tx, rx) = mpsc::channel();
        let token = stop.clone();
        let worker = thread::Builder::new()
            .name("carve-steam".into())
            .spawn(move || {
                if let Err(e) = callback::listen(&url, &issuer, &dir, &token, launch, &tx) {
                    let _ = tx.send(Err(e));
                }
            })?;
        Ok(Self {
            rx,
            stop,
            worker: worker.thread().clone(),
        })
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
            Err(e) => self.error(e),
            _ => {}
        }
    }

    pub fn signing_in(&self) -> bool {
        self.steam.pending()
    }

    pub(crate) fn steam_action(&mut self) -> Result<()> {
        if self.steam.login.take().is_some() {
            self.message("Steam sign-in cancelled");
        } else if self.steam.claim.is_some() {
            self.steam.sign_out(&mut self.options.profile)?;
            self.account_notice("Signed out");
        } else {
            self.steam.login = Some(Login::start(
                &self.options.profile,
                PIN.into(),
                callback::open,
            )?);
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
        let Some(login) = &self.steam.login else {
            return false;
        };
        let result = match login.rx.try_recv() {
            Ok(stage) if login.stop.running() => {
                stage.and_then(|s| s.install(&mut self.options.profile))
            }
            Err(mpsc::TryRecvError::Empty) if login.stop.running() => return false,
            Err(mpsc::TryRecvError::Disconnected) => Err(anyhow::anyhow!("Steam sign-in stopped")),
            _ => Err(anyhow::anyhow!("Steam sign-in timed out")),
        };
        self.steam.login = None;
        self.hits.clear();
        self.hover = None;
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
