use super::*;
use crate::config::ClientAuth;
use auth::Issuer;
const ISS: &str = "carve-rs.dev";
const KID: &str = "k1";
use std::net::SocketAddr;

#[test]
fn only_safe_https_or_literal_loopback_can_launch() {
    for s in [
        URL,
        "https://issuer.example/test/",
        "http://127.0.0.1:8080",
        "http://[::1]:8000",
    ] {
        assert!(base(s).is_ok(), "{s}");
    }
    for s in [
        "http://issuer.example",
        "http://localhost:80",
        "http://127.0.0.1.example:80",
        "http://127.0.0.1",
        "http://[::1]:0",
        "https://bad@host",
        "https://host/?x=1",
        "https://a;ls",
        "file:///test",
        "https://bad\n",
    ] {
        assert!(base(s).is_err(), "{s}");
    }
    for (bytes, encoded) in [
        (&b"foo"[..], "Zm9v"),
        (&[255, 254][..], "__4"),
        (&[251][..], "-w"),
    ] {
        assert_eq!(encode(bytes), encoded);
        assert_eq!(&decode(encoded).unwrap()[..], bytes);
    }
    for bad in ["=", "A", "Zg==", "Zm9", "汉", &"a".repeat(684)] {
        assert!(decode(bad).is_none());
    }
}

struct Browser {
    address: SocketAddr,
    state: String,
    public: [u8; 32],
}

fn menu() -> Result<(Lobby, PathBuf)> {
    let dir = crate::test_level::directory()?;
    let path = dir.join("client.toml");
    fs::write(
        &path,
        "# retained\nname='Guest'\nauth_url='http://127.0.0.1:8080'\n",
    )?;
    let options = Options::parse(vec!["--config".into(), path.into(), "--no-game".into()])?
        .context("options")?;
    Ok((Lobby::new(options), dir))
}

impl Browser {
    fn start(m: &mut Lobby, issuer: &Issuer) -> Result<Self> {
        Self::with_keys(m, vec![IssuerKey::new(ISS, KID, &issuer.public_key())])
    }
    fn with_keys(m: &mut Lobby, issuer_keys: Vec<IssuerKey>) -> Result<Self> {
        let (tx, receipt) = mpsc::channel();
        m.options.profile.update_with_receipt(
            |cfg| {
                cfg.auth = Some(ClientAuth { issuer_keys });
                Ok(())
            },
            Some(tx),
        )?;
        ensure!(
            receipt.recv_timeout(Duration::from_secs(3))?,
            "issuer profile failed"
        );
        let (send, recv) = mpsc::channel();
        m.steam.login = Some(Login::start(&m.options.profile, move |url| {
            send.send(url)?;
            Ok(())
        })?);
        let url = recv.recv_timeout(Duration::from_secs(3))?;
        let q = url
            .strip_prefix("http://127.0.0.1:8080/login?")
            .context("url")?;
        let addr = format!("127.0.0.1:{}", param(q, "port").context("port")?);
        let state = param(q, "state").context("state")?.to_owned();
        assert_eq!(state.len(), 43);
        assert!(state.bytes().all(|c| ALPHABET.contains(&c)));
        let public = auth::parse_public_key(param(q, "pubkey").context("key")?)?;
        Ok(Self {
            address: addr.parse()?,
            state,
            public,
        })
    }
    fn get(&self, path: &str) -> Result<String> {
        let mut s = TcpStream::connect(self.address)?;
        s.set_read_timeout(Some(Duration::from_secs(4)))?;
        write!(s, "GET {path} HTTP/1.1\r\nHost: {}\r\n\r\n", self.address)?;
        let mut response = String::new();
        s.read_to_string(&mut response)?;
        Ok(response)
    }
    fn callback(&self, m: &mut Lobby, value: &str) -> Result<String> {
        thread::scope(|scope| {
            let client =
                scope.spawn(|| self.get(&format!("/callback?state={}&{value}", self.state)));
            let start = Instant::now();
            while !m.poll_steam() {
                ensure!(start.elapsed() < Duration::from_secs(4), "login stalled");
                thread::sleep(Duration::from_millis(2));
            }
            client.join().ok().context("browser")?
        })
    }
    fn certificate(&self, issuer: &Issuer, expired: bool) -> Result<String> {
        self.signed(issuer, ISS, KID, AUD, expired)
    }
    fn signed(
        &self,
        issuer: &Issuer,
        iss: &str,
        kid: &str,
        aud: &str,
        expired: bool,
    ) -> Result<String> {
        let now = auth::now();
        let cert = issuer.issue(&Claim {
            account_id: 17,
            steam_id64: Some(5),
            iss: iss.try_into().map_err(|_| anyhow::anyhow!("test issuer"))?,
            kid: kid.try_into().map_err(|_| anyhow::anyhow!("test key"))?,
            aud: aud
                .try_into()
                .map_err(|_| anyhow::anyhow!("test audience"))?,
            display_name: "Player <A&B>".try_into()?,
            provider: "steam".try_into()?,
            assurance: 1,
            iat: now - 60,
            nbf: now - 60,
            exp: if expired { now - 1 } else { now + 300 },
            client_pubkey: self.public,
        })?;
        Ok(format!("cert={}", encode(&cert)))
    }
}

#[test]
fn loopback_ignores_strays_checks_csrf_and_installs_only_a_verified_private_ticket() -> Result<()> {
    let (mut m, dir) = menu()?;
    let issuer = Issuer::generate()?;
    let browser = Browser::start(&mut m, &issuer)?;
    assert!(browser.get("/favicon.ico")?.contains("404 Not Found"));
    assert!(
        browser
            .get("/callback?state=bad&error=cancelled")?
            .contains("400 Bad Request")
    );
    assert!(m.signing_in() && !dir.join(FILE).exists());
    let response = browser.callback(&mut m, &browser.certificate(&issuer, false)?)?;
    assert!(response.contains("200 OK") && response.contains("Cache-Control: no-store"));
    assert!(
        response.contains("Signed in to Carve as Player &lt;A&amp;B&gt;. You can close this tab.")
    );
    let ticket = Ticket::load(&dir.join(FILE))?;
    assert_eq!(
        ticket.verify_issued(&issuer.public_key(), ISS, KID, AUD, auth::now())?,
        m.steam.claim.context("claim")?
    );
    assert_eq!(m.options.connection_name(Some(&ticket))?, "Player <A&B>");
    assert_eq!(m.options.name, "Guest");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            fs::metadata(dir.join(FILE))?.permissions().mode() & 0o777,
            0o600
        );
    }
    let path = dir.join("client.toml");
    assert_eq!(
        Profile::load(Some(path.clone()), true)?.data.auth_ticket,
        Some(FILE.into())
    );
    assert!(fs::read_to_string(&path)?.contains("# retained"));
    m.live.current_hub = true;
    m.steam_action()?;
    assert!(m.note.as_ref().is_some_and(|(s, _)| s.contains("next Hub")));
    assert!(!dir.join(FILE).exists() && m.steam.claim.is_none());
    assert!(Profile::load(Some(path), true)?.data.auth_ticket.is_none());
    fs::remove_dir_all(dir)?;
    Ok(())
}

#[test]
fn wrong_issuer_expiry_malformed_callback_and_steam_denial_do_not_persist() -> Result<()> {
    let (mut m, dir) = menu()?;
    let issuer = Issuer::generate()?;
    for case in 0..4 {
        let browser = Browser::start(&mut m, &issuer)?;
        let query = match case {
            0 => browser.certificate(&Issuer::generate()?, false)?,
            1 => browser.certificate(&issuer, true)?,
            2 => "cert=not.valid".to_owned(),
            _ => "error=cancelled".to_owned(),
        };
        let response = browser.callback(&mut m, &query)?;
        assert!(response.contains(if case == 3 {
            "200 OK"
        } else {
            "400 Bad Request"
        }));
        assert!(!m.signing_in() && !dir.join(FILE).exists() && m.steam.claim.is_none());
        assert!(m.options.profile.data.auth_ticket.is_none());
    }
    assert!(
        m.note
            .as_ref()
            .is_some_and(|(s, _)| s.contains("cancelled"))
    );
    fs::remove_dir_all(dir)?;
    Ok(())
}

#[test]
fn native_profile_failure_never_acknowledges_or_keeps_a_ticket() -> Result<()> {
    let (mut m, dir) = menu()?;
    m.options.profile.background()?;
    let issuer = Issuer::generate()?;
    let browser = Browser::start(&mut m, &issuer)?;
    // Simulate an invalid external edit after the settings were loaded.
    let path = dir.join("client.toml");
    fs::write(&path, "[invalid")?;
    let response = browser.callback(&mut m, &browser.certificate(&issuer, false)?)?;
    assert!(response.contains("400 Bad Request") && !response.contains("Signed in to Carve"));
    assert!(m.steam.claim.is_none() && m.options.profile.data.auth_ticket.is_none());
    drop(m);
    assert!(!dir.join(FILE).exists());
    assert_eq!(fs::read_to_string(&path)?, "[invalid");
    let mut entries = fs::read_dir(&dir)?
        .map(|e| e.map(|e| e.path()))
        .collect::<std::io::Result<Vec<_>>>()?;
    entries.sort();
    assert_eq!(entries, [path, dir.join("empty")]);
    fs::remove_dir_all(dir)?;
    Ok(())
}

#[test]
fn cancel_interrupts_a_partial_callback_and_expired_or_missing_profile_is_guest() -> Result<()> {
    let (mut m, dir) = menu()?;
    let issuer = Issuer::generate()?;
    let browser = Browser::start(&mut m, &issuer)?;
    let mut stalled = TcpStream::connect(browser.address)?;
    stalled.set_read_timeout(Some(Duration::from_millis(500)))?;
    stalled.write_all(b"GET /callback?")?;
    thread::sleep(Duration::from_millis(45));
    m.steam_action()?;
    let mut response = String::new();
    match stalled.read_to_string(&mut response) {
        Ok(_) => (),
        Err(e)
            if matches!(
                e.kind(),
                ErrorKind::ConnectionReset
                    | ErrorKind::ConnectionAborted
                    | ErrorKind::UnexpectedEof
            ) => {}
        Err(e) => return Err(e.into()),
    }
    assert!(!m.signing_in() && !dir.join(FILE).exists());
    m.options.profile.data.auth_ticket = Some(FILE.into());
    assert!(m.options.ticket()?.is_none());
    issuer
        .mint(7, "steam", "Test", KID, AUD, auth::now() - 1)?
        .save(&dir.join(FILE))?;
    m.load_steam();
    assert!(m.options.ticket()?.is_none() && m.steam.claim.is_none());
    assert_eq!(m.note.as_ref().map(|n| n.0.as_str()), Some(EXPIRED));
    m.note = None;
    let expired = issuer
        .mint(7, "steam", "Test", KID, AUD, auth::now() - 1)?
        .claim()?;
    m.steam.claim = Some(expired);
    assert!(m.poll_steam());
    assert!(m.steam.claim.is_none());
    assert_eq!(m.note.as_ref().map(|n| n.0.as_str()), Some(EXPIRED));
    assert!(!m.poll_steam());
    fs::remove_dir_all(dir)?;
    Ok(())
}

#[test]
fn rollover_overlap_and_removal_apply_to_loopback_and_saved_tickets() -> Result<()> {
    let a = Issuer::generate()?;
    let b = Issuer::generate()?;
    let keys = vec![
        IssuerKey::new(ISS, "k1", &a.public_key()),
        IssuerKey::new(ISS, "k2", &b.public_key()),
        IssuerKey::new("other.example", "k1", &b.public_key()),
    ];
    for (issuer, iss, kid) in [
        (&a, ISS, "k1"),
        (&b, ISS, "k2"),
        (&b, "other.example", "k1"),
    ] {
        let (mut m, dir) = menu()?;
        let browser = Browser::with_keys(&mut m, keys.clone())?;
        let signed = browser.signed(issuer, iss, kid, AUD, false)?;
        assert!(browser.callback(&mut m, &signed)?.contains("200 OK"));
        let mut options = m.options.clone();
        options.profile = Profile::load(Some(dir.join("client.toml")), true)?;
        let (_, claim) = options.credential()?.context("persisted login")?;
        assert_eq!((claim.iss.as_str(), claim.kid.as_str()), (iss, kid));
        options
            .profile
            .data
            .auth
            .as_mut()
            .unwrap()
            .issuer_keys
            .retain(|p| p.iss != iss || p.kid != kid);
        assert!(options.credential().is_err());
        assert!(options.ticket()?.is_none());
        fs::remove_dir_all(dir)?;
    }
    Ok(())
}

#[test]
fn no_fallback_for_unlisted_pairs_wrong_audience_or_mismatched_signer() -> Result<()> {
    let a = Issuer::generate()?;
    let b = Issuer::generate()?;
    let keys = vec![
        IssuerKey::new(ISS, "k1", &a.public_key()),
        IssuerKey::new(ISS, "k2", &b.public_key()),
    ];
    for (issuer, iss, kid, aud) in [
        (&a, ISS, "k3", AUD),
        (&a, ISS, "K1", AUD),
        (&a, "other.example", "k1", AUD),
        (&b, ISS, "k1", AUD),
        (&a, ISS, "k1", "other"),
    ] {
        let (mut m, dir) = menu()?;
        let browser = Browser::with_keys(&mut m, keys.clone())?;
        let signed = browser.signed(issuer, iss, kid, aud, false)?;
        assert!(
            browser
                .callback(&mut m, &signed)?
                .contains("400 Bad Request")
        );
        assert!(!dir.join(FILE).exists() && m.steam.claim.is_none());
        let ticket = issuer.mint_claims(
            17,
            "steam",
            "Test",
            kid,
            aud,
            auth::now() + 60,
            (iss, Some(5)),
        )?;
        ticket.save(&dir.join(FILE))?;
        m.options.profile.data.auth_ticket = Some(dir.join(FILE));
        assert!(m.options.credential().is_err());
        fs::remove_dir_all(dir)?;
    }
    Ok(())
}

#[cfg(feature = "audio")]
impl Lobby {
    /// Exercise the actual listener and the native background profile writer.
    /// No browser or platform account is involved in the capture.
    pub(crate) fn capture_login(mut draw: impl FnMut(&mut Self, &str) -> Result<()>) -> Result<()> {
        let (mut m, dir) = menu()?;
        m.options.profile.background()?;
        let issuer = Issuer::generate()?;
        draw(&mut m, "guest")?;
        let browser = Browser::start(&mut m, &issuer)?;
        draw(&mut m, "pending")?;
        let response = browser.callback(&mut m, &browser.certificate(&issuer, false)?)?;
        ensure!(response.contains("200 OK"), "login not acknowledged");
        for signed in [true, false] {
            if !signed {
                m.steam_action()?;
            }
            let at = Instant::now();
            loop {
                let profile = Profile::load(Some(dir.join("client.toml")), true)?;
                if signed {
                    ensure!(
                        profile.data.auth_ticket.as_deref() == Some(Path::new(FILE)),
                        "early sign-in acknowledgement"
                    );
                }
                if profile.data.auth_ticket.is_some() == signed {
                    break;
                }
                ensure!(
                    at.elapsed() < Duration::from_secs(3),
                    "profile was not persisted"
                );
                thread::sleep(POLL);
            }
            ensure!(dir.join(FILE).exists() == signed, "unexpected ticket state");
            draw(&mut m, if signed { "signed-in" } else { "signed-out" })?;
        }
        drop(m);
        fs::remove_dir_all(dir)?;
        Ok(())
    }
}
