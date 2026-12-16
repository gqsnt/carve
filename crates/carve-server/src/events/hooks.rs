//! One optional off-tick consumer. Only a committed WR receipt can
//! authorize a dispatch. An extension cannot provide a URL or payload.
use super::*;
use carve_db::{RecordId, Run};
use std::sync::mpsc::{self, Receiver, SyncSender};

#[derive(Clone, Copy, Debug)]
pub struct WorldRecord {
    pub id: RecordId,
    pub run: Run,
}
#[derive(Default)]
pub(super) struct Hooks {
    output: Option<SyncSender<WorldRecord>>,
    pending: Option<WorldRecord>,
    dropped: u64,
}
impl Hooks {
    pub fn send(&mut self, id: u64) {
        if let Some(v) = self.pending.take_if(|v| v.id.0 as u64 == id)
            && let Some(tx) = &self.output
            && tx.try_send(v).is_err()
        {
            self.dropped += 1;
        }
    }
}
impl MapWorld {
    pub fn subscribe_world_records(&mut self) -> Receiver<WorldRecord> {
        let (tx, rx) = mpsc::sync_channel(64);
        self.events.hooks.output = Some(tx);
        rx
    }
    pub fn dropped_webhooks(&self) -> u64 {
        self.events.hooks.dropped
    }
    pub(crate) fn record_event(&mut self, id: RecordId, run: Run) {
        self.events.hooks.pending = Some(WorldRecord { id, run });
        for n in 0..self.events.plugins.len() {
            if self.events.plugins[n].ext.capabilities() & WEBHOOK != 0 {
                self.signal(
                    n,
                    Signal::WorldRecord {
                        run: id.0 as u64,
                        elapsed_ns: run.elapsed_ns,
                        track: run.board.track,
                        stage: run.board.stage,
                    },
                );
            }
        }
        self.events.hooks.pending = None;
    }
}

impl MapWorld {
    #[cfg(not(feature = "webhooks"))]
    pub(crate) fn start_wr_webhook(&mut self) -> Result<()> {
        anyhow::bail!("discord_wr requires the carve-server webhooks feature")
    }
    #[cfg(feature = "webhooks")]
    pub(crate) fn start_wr_webhook(&mut self) -> Result<()> {
        ensure!(
            self.events
                .plugins
                .iter()
                .any(|p| p.ext.capabilities() & WEBHOOK != 0),
            "no WR hook extension enabled"
        );
        let target = std::env::var("CARVE_WR_WEBHOOK").context("missing CARVE_WR_WEBHOOK")?;
        let uri = target
            .parse::<ureq::http::Uri>()
            .ok()
            .context("invalid WR webhook address")?;
        ensure!(
            uri.scheme_str() == Some("https")
                && uri.authority().is_some_and(|a| !a.as_str().contains('@'))
                && uri.host().is_some(),
            "HTTPS webhook required"
        );
        let rx = self.subscribe_world_records();
        outbound::worker(target, self.arena.name.clone(), rx)?;
        Ok(())
    }
}

#[cfg(feature = "webhooks")]
mod outbound {
    use super::*;
    use std::{thread, time::Duration};
    use ureq::{Agent, tls::TlsConfig};

    #[expect(deprecated, reason = "Use the workspace's pinned rustls ring provider")]
    fn agent() -> Agent {
        let tls = TlsConfig::builder()
            .unversioned_rustls_crypto_provider(rustls::crypto::ring::default_provider().into())
            .build();
        Agent::config_builder()
            .tls_config(tls)
            .proxy(None)
            .max_redirects(0)
            .timeout_global(Some(Duration::from_secs(4)))
            .build()
            .into()
    }
    pub(super) fn worker(
        target: String,
        map: String,
        rx: Receiver<WorldRecord>,
    ) -> std::io::Result<thread::JoinHandle<()>> {
        thread::Builder::new()
            .name("carve-wr-hook".into())
            .spawn(move || {
                let agent = agent();
                while let Ok(event) = rx.recv() {
                    let run = event.run;
                    let message = format!(
                        "World record  •  {map}  •  track {} / stage {}  •  {}  •  run #{}",
                        run.board.track,
                        run.board.stage,
                        carve_plugins::Time(run.elapsed_ns),
                        event.id.0
                    );
                    let body =
                        serde_json::json!({"content":message,"allowed_mentions":{"parse":[]}})
                            .to_string();
                    if !agent
                        .post(&target)
                        .header("Content-Type", "application/json")
                        .send(body.as_str())
                        .is_ok_and(|r| r.status().is_success())
                    {
                        // Never log a credential-bearing URL, response body or transport error.
                        eprintln!("WR webhook delivery failed for run {}", event.id.0);
                    }
                }
            })
    }

    #[cfg(test)]
    #[test]
    fn loopback_no_redirect_and_no_mentions() -> Result<()> {
        use carve_db::{AccountId, Board, MapId};
        use carve_sim::{SimVersion, TickRate};
        use std::{
            io::{Read, Write},
            net::TcpListener,
        };
        let http = TcpListener::bind("127.0.0.1:0")?;
        let (tx, rx) = mpsc::sync_channel(2);
        let url = format!("http://{}/fixture", http.local_addr()?);
        let job = worker(url.clone(), "@everyone".into(), rx)?;
        let run = Run {
            board: Board {
                map: MapId(1),
                sim_version: SimVersion::BhopV1,
                content: Default::default(),
                rules: [0; 32],
                track: 0,
                stage: 0,
                style: Default::default(),
            },
            player: AccountId(14),
            rate: TickRate::Hundred,
            ticks: 64,
            elapsed_ns: 640_000_000,
            strafes: 1,
            jumps: 1,
            sync: 0,
            finish_speed: None,
        };
        tx.send(WorldRecord {
            id: RecordId(73),
            run,
        })?;
        drop(tx);
        http.set_nonblocking(true)?;
        let before = std::time::Instant::now();
        let mut s = loop {
            if let Ok((s, _)) = http.accept() {
                break s;
            }
            ensure!(
                before.elapsed() < Duration::from_secs(5),
                "listener timeout"
            );
            thread::yield_now()
        };
        s.set_read_timeout(Some(Duration::from_secs(3)))?;
        let mut bytes = Vec::new();
        let mut part = [0; 512];
        while bytes.last() != Some(&b'}') && bytes.len() < 4096 {
            let n = s.read(&mut part)?;
            if n == 0 {
                break;
            }
            bytes.extend_from_slice(&part[..n]);
        }
        let text = std::str::from_utf8(&bytes)?;
        assert!(text.starts_with("POST /fixture "));
        let json: serde_json::Value =
            serde_json::from_str(text.split_once("\r\n\r\n").context("body")?.1)?;
        assert_eq!(json["allowed_mentions"]["parse"], serde_json::json!([]));
        assert!(json["content"].as_str().unwrap().contains("run #73"));
        write!(
            s,
            "HTTP/1.1 307 Temporary Redirect\r\nLocation: {url}\r\nConnection: close\r\nContent-Length: 0\r\n\r\n"
        )?;
        drop(s);
        job.join().unwrap();
        assert_eq!(
            http.accept().unwrap_err().kind(),
            std::io::ErrorKind::WouldBlock
        );
        Ok(())
    }
}
