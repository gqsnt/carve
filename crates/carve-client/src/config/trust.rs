//! Official pins come from the profile. TOFU records are write-once per
//! endpoint and live beside it, independent of preference saves and cache eviction.
use super::*;
use carve_net::{HubTrust, NetError, auth::parse_public_key};
use carve_sim::Hash;
use std::sync::{Arc, Mutex};

pub(super) type Known = Arc<Mutex<BTreeMap<SocketAddr, Hash>>>;

fn canonical(addr: SocketAddr) -> SocketAddr {
    match addr {
        SocketAddr::V6(v6) if v6.ip().to_ipv4_mapped().is_some() => {
            SocketAddr::new(addr.ip().to_canonical(), addr.port())
        }
        _ => addr,
    }
}

fn pins(keys: &[String]) -> Result<Vec<Hash>> {
    ensure!(
        (1..=2).contains(&keys.len()),
        "a Hub requires one or two pinned keys"
    );
    let keys = keys
        .iter()
        .map(|s| parse_public_key(s))
        .collect::<Result<Vec<_>>>()?;
    ensure!(keys.len() == 1 || keys[0] != keys[1], "duplicate Hub pin");
    Ok(keys)
}

impl ClientConfig {
    pub(super) fn validate_pins(&self) -> Result<()> {
        for (&addr, keys) in &self.pinned_hubs {
            Endpoint {
                address: addr,
                name: String::new(),
            }
            .validate()?;
            ensure!(
                canonical(addr) == addr,
                "use an IPv4 literal for mapped Hub addresses"
            );
            pins(keys).with_context(|| format!("invalid pins for {addr}"))?;
        }
        Ok(())
    }
}

fn read_key(path: &Path) -> Result<Option<Hash>> {
    let file = match File::open(path) {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.into()),
    };
    let mut hex = String::new();
    file.take(65).read_to_string(&mut hex)?;
    Ok(Some(parse_public_key(&hex).with_context(|| {
        format!("invalid Hub key in {}", path.display())
    })?))
}

impl Profile {
    fn hub_record(&self, addr: SocketAddr) -> Option<PathBuf> {
        let mut dir = self.path.as_ref()?.as_os_str().to_owned();
        dir.push(".hubs");
        Some(PathBuf::from(dir).join(addr.to_string().replace(':', "_")))
    }

    pub(crate) fn hub_trust(&self, addr: SocketAddr) -> Result<HubTrust> {
        let addr = canonical(addr);
        if let Some(keys) = self.data.pinned_hubs.get(&addr) {
            return Ok(HubTrust::Pinned(pins(keys)?));
        }
        let known = if let Some(path) = self.hub_record(addr) {
            read_key(&path)?
        } else {
            self.known_hubs
                .lock()
                .ok()
                .context("Hub key cache unavailable")?
                .get(&addr)
                .copied()
        };
        Ok(HubTrust::Tofu { known })
    }

    /// Called only after a signed Offer and authenticated catalog or Lobby admission.
    /// Two loading workers racing first use must agree on one signer.
    pub(crate) fn remember_hub(&self, addr: SocketAddr, key: Hash) -> Result<()> {
        let addr = canonical(addr);
        if let Some(keys) = self.data.pinned_hubs.get(&addr) {
            ensure!(pins(keys)?.contains(&key), NetError::HubIdentityMismatch);
            return Ok(());
        }
        if let Some(path) = self.hub_record(addr) {
            fs::create_dir_all(path.parent().context("missing Hub key directory")?)?;
            match File::create_new(&path) {
                Ok(mut file) => {
                    file.write_all(carve_sim::manifest::hex(key).as_bytes())?;
                    file.sync_data()?;
                }
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                    ensure!(read_key(&path)? == Some(key), NetError::HubIdentityMismatch);
                }
                Err(e) => return Err(e.into()),
            }
        } else {
            let mut keys = self
                .known_hubs
                .lock()
                .ok()
                .context("Hub key cache unavailable")?;
            ensure!(
                *keys.entry(addr).or_insert(key) == key,
                NetError::HubIdentityMismatch
            );
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use carve_net::auth::ServerKey;
    #[test]
    fn first_contact_persists_without_editing_preferences_or_overwriting_changes() -> Result<()> {
        let a = ServerKey::generate()?.public();
        let b = ServerKey::generate()?.public();
        let addr = "127.0.0.1:2312".parse()?;
        let mapped = "[::ffff:127.0.0.1]:2312".parse()?;
        let root =
            std::env::temp_dir().join(format!("carve-trust-{}", carve_sim::manifest::hex(a)));
        fs::create_dir(&root)?;
        let path = root.join("client.toml");
        fs::write(&path, "# original\n")?;
        let p = Profile::load(Some(path.clone()), true)?;
        assert_eq!(p.hub_trust(addr)?, HubTrust::first_contact());
        p.remember_hub(mapped, a)?;
        let q = Profile::load(Some(path.clone()), true)?;
        assert_eq!(q.hub_trust(addr)?, HubTrust::Tofu { known: Some(a) });
        q.remember_hub(addr, a)?;
        let err = q.remember_hub(mapped, b).unwrap_err();
        assert!(matches!(
            err.downcast_ref::<NetError>(),
            Some(NetError::HubIdentityMismatch)
        ));
        assert_eq!(fs::read_to_string(&path)?, "# original\n");
        assert_eq!(p.hub_trust(mapped)?, HubTrust::Tofu { known: Some(a) });
        fs::write(q.hub_record(addr).unwrap(), "broken")?;
        assert!(q.hub_trust(addr).is_err());
        fs::remove_dir_all(&root)?;
        let mem = Profile::load(None, false)?;
        mem.clone().remember_hub(addr, a)?;
        assert_eq!(mem.hub_trust(mapped)?, HubTrust::Tofu { known: Some(a) });
        assert!(mem.remember_hub(mapped, b).is_err());
        Ok(())
    }
    #[test]
    fn profile_accepts_exactly_one_or_two_distinct_strong_pins() -> Result<()> {
        let addr = "[::1]:2400".parse()?;
        let a = ServerKey::generate()?.public();
        let b = ServerKey::generate()?.public();
        let k = carve_sim::manifest::hex(a);
        let mut p = Profile::load(None, false)?;
        for keys in [
            vec![],
            vec!["00".repeat(32)],
            vec!["x".into()],
            vec![k.clone(); 2],
            vec![k.clone(); 3],
        ] {
            p.data.pinned_hubs.insert(addr, keys);
            assert!(p.data.validate().is_err());
        }
        for keys in [vec![a], vec![a, b]] {
            p.data.pinned_hubs.insert(
                addr,
                keys.iter().copied().map(carve_sim::manifest::hex).collect(),
            );
            p.data.validate()?;
            p.data = toml::from_str(&toml::to_string(&p.data)?)?;
            assert_eq!(p.hub_trust(addr)?, HubTrust::Pinned(keys));
        }
        Ok(())
    }
}
