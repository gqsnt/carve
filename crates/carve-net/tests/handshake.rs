use anyhow::{Context, Result};
use carve_net::{
    auth::{Credentials, Gate, Initiator, ServerKey},
    *,
};
use carve_sim::{Mode, Physics};
use std::net::SocketAddr;

fn peer() -> SocketAddr {
    ([127, 0, 0, 1], 4600).into()
}
fn info() -> ServerInfo {
    ServerInfo {
        name: "x".repeat(80).as_str().try_into().unwrap(),
        map: "m".repeat(TEXT).as_str().try_into().unwrap(),
        identity: Identity {
            directory: 7,
            gameplay_sha256: [1; 32],
            supplement_sha256: [2; 32],
            ..Default::default()
        },
        mode: Mode::Bhop,
        physics: Physics::BHOP,
        players: 1,
        capacity: 512,
        features: ServerInfo::RANKED,
    }
}
fn request() -> Hello {
    let identity = Identity {
        directory: 8,
        ..info().identity
    };
    Hello::new(9, identity, "runner".try_into().unwrap())
}
fn exchange(signer: Option<&ServerKey>) -> Result<(Initiator, Packet)> {
    let gate = Gate::new()?;
    let init = Initiator::new(request())?;
    let cookie = gate.cookie(peer(), init.hello, 10).context("cookie")?;
    let prove = init.answer(&decode(&cookie).unwrap()).context("prove")?;
    let verified = gate
        .validate(peer(), &decode(&prove).unwrap(), 10)
        .context("verified")?;
    let (_, offer) = verified.offer_as(info(), signer)?;
    Ok((init, offer))
}

fn login(
    signer: Option<&ServerKey>,
    trust: &HubTrust,
    address: SocketAddr,
    prior: Option<&auth::Resume>,
) -> Result<Option<auth::Resume>> {
    let (init, packet) = exchange(signer)?;
    let (_, _, _, resume) = init.accept_hub(
        &packet,
        address,
        Credentials {
            trust,
            ticket: None,
            resume: prior,
        },
    )?;
    Ok(resume)
}

fn refused(result: Result<Option<auth::Resume>>) -> NetError {
    result
        .err()
        .expect("unexpected acceptance")
        .downcast()
        .unwrap()
}

#[test]
fn signed_first_contact_dual_pins_and_resume_continuity() -> Result<()> {
    let a = ServerKey::generate()?;
    let b = ServerKey::generate()?;
    let tofu = HubTrust::first_contact();
    let prior = login(Some(&a), &tofu, peer(), None)?.context("missing verified identity")?;
    assert_eq!(prior.server(), a.public());
    let known = HubTrust::Tofu {
        known: Some(prior.server()),
    };
    let single = HubTrust::Pinned(vec![a.public()]);
    let dual = HubTrust::Pinned(vec![a.public(), b.public()]);
    for trust in [&tofu, &known, &single, &dual] {
        assert!(matches!(
            refused(login(None, trust, peer(), None)),
            NetError::UnsignedOffer
        ));
        assert_eq!(
            login(Some(&a), trust, peer(), Some(&prior))?
                .unwrap()
                .server(),
            a.public()
        );
    }
    for trust in [
        &known,
        &single,
        &HubTrust::Pinned(vec![]),
        &HubTrust::Pinned(vec![b.public(); 2]),
        &HubTrust::Pinned(vec![b.public(); 3]),
    ] {
        assert!(matches!(
            refused(login(Some(&b), trust, peer(), None)),
            NetError::HubIdentityMismatch
        ));
    }
    assert_eq!(
        login(Some(&b), &dual, peer(), None)?.unwrap().server(),
        b.public()
    );
    assert!(matches!(
        refused(login(Some(&b), &dual, peer(), Some(&prior))),
        NetError::HubIdentityMismatch
    ));
    let local = HubTrust::AllowUnsignedLocalOnly;
    assert!(login(None, &local, peer(), None)?.is_none());
    assert!(matches!(
        refused(login(None, &local, ([192, 0, 2, 1], 4000).into(), None)),
        NetError::UnsignedOffer
    ));
    let (init, mut packet) = exchange(Some(&a))?;
    let n = packet.len();
    packet[n - 5] ^= 1;
    checksum(&mut packet);
    assert!(matches!(
        init.accept_hub(
            &packet,
            peer(),
            Credentials {
                trust: &single,
                ticket: None,
                resume: None
            }
        ),
        Err(NetError::HubIdentityMismatch)
    ));
    Ok(())
}

fn checksum(packet: &mut [u8]) {
    let n = packet.len() - 4;
    let crc = crc32fast::hash(&packet[..n]);
    packet[n..].copy_from_slice(&crc.to_le_bytes());
}

#[test]
fn key_commitment_is_checked_even_if_both_copies_change() -> Result<()> {
    let gate = Gate::new()?;
    let client = Initiator::new(request())?;
    let cookie = gate.cookie(peer(), client.hello, 45).unwrap();
    let prove = client.answer(&decode(&cookie).unwrap()).unwrap();
    let valid = |b: &[u8]| gate.validate(peer(), &decode(b).unwrap(), 45).is_some();
    assert!(valid(&prove));
    let end = prove.len() - 4;
    for i in 0..32 {
        let mut bad = prove.clone();
        bad[53 + i] ^= 1;
        checksum(&mut bad);
        assert!(!valid(&bad));
        bad[87 + 27 + i] ^= 1;
        checksum(&mut bad[87..end]);
        checksum(&mut bad);
        assert!(!valid(&bad));
    }
    assert!(valid(&prove));
    Ok(())
}

#[test]
fn n_plus_one_client_negotiates_signed_n_and_disjoint_ranges_upgrade() -> Result<()> {
    let mut hello = request();
    hello.max_version = 21;
    hello.capabilities |= 1 << 31;
    let init = Initiator::new(hello)?;
    let request = encode::hello(0, init.hello).unwrap();
    assert!(upgrade_reply(&request).is_none());
    let received = decode(&request).and_then(|p| p.hello()).unwrap();
    assert_eq!(received, init.hello);
    let gate = Gate::new()?;
    let cookie = gate.cookie(peer(), received, 10).unwrap();
    let prove = init.answer(&decode(&cookie).unwrap()).unwrap();
    let verified = gate.validate(peer(), &decode(&prove).unwrap(), 10).unwrap();
    let signer = ServerKey::generate()?;
    let (mut server, offer) = verified.offer_as(info(), Some(&signer))?;
    assert!(
        cookie.len() <= request.len() && offer.len() <= request.len() && offer.len() <= prove.len()
    );
    assert!(encode::info(9, info()).unwrap().len() <= encode::query(9).unwrap().len());
    let mut query = encode::query(19).unwrap();
    query[14] = 21;
    checksum(&mut query);
    assert_eq!(decode(&query).unwrap().query_version(), Some(20));
    assert!(encode::info_at(19, info(), 21).is_none());
    assert_eq!(decode(&offer).unwrap().offer().unwrap().version, 20);
    let (_, mut client, join, _) = init.accept_hub(
        &offer,
        peer(),
        Credentials {
            trust: &HubTrust::Pinned(vec![signer.public()]),
            ticket: None,
            resume: None,
        },
    )?;
    let mut sealed = client.seal(&join).unwrap();
    assert_eq!(sealed[3], 20);
    sealed[3] = 21;
    assert!(server.open(&mut sealed).is_none());
    sealed[3] = 20;
    assert_eq!(server.open(&mut sealed).unwrap().kind, PacketKind::Join);
    for (low, high, capabilities) in [
        (21, 21, CAPS),
        (19, 19, CAPS),
        (21, 20, CAPS),
        (20, 21, 0x1fff),
    ] {
        let h = encode::hello(
            0,
            Hello {
                min_version: low,
                max_version: high,
                capabilities,
                ..hello
            },
        )
        .unwrap();
        assert!(decode(&h).unwrap().hello().is_none());
        let reply = upgrade_reply(&h).unwrap();
        assert!(reply.len() <= h.len());
        assert_eq!(
            decode(&reply).unwrap().rejection().unwrap().reason,
            RejectReason::UpgradeRequired
        );
    }
    Ok(())
}

#[test]
fn reject_codes_are_stable_and_unknown_codes_are_not_actions() {
    use RejectReason::*;
    let reasons = [
        Other,
        UpgradeRequired,
        MapMismatch,
        ServerFull,
        RateLimited,
        AuthRequired,
        AuthExpired,
        AuthRevoked,
        Banned,
        InvalidSession,
        HubIdentityMismatch,
    ];
    for code in 0..=u8::MAX {
        let expected = reasons.get(usize::from(code)).copied().unwrap_or(Other);
        assert_eq!(RejectReason::from_wire_id(code), expected);
        if expected != Other {
            assert_eq!(expected.wire_id(), code);
        }
        for text in ["", "Unexpected wording"] {
            let mut packet = encode::reject(1, expected, text).unwrap();
            packet[13] = code;
            checksum(&mut packet);
            let got = decode(&packet).unwrap().rejection().unwrap();
            assert_eq!(got.reason, expected);
            assert_eq!(got.text.as_str(), text);
        }
    }
    assert!(encode::reject(9, Other, &"a".repeat(TEXT + 1)).is_none());
}
