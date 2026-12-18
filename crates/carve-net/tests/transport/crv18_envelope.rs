//! Frozen values are independent of the current encoder's enum order.
use super::*;
use carve_net::{Rewind, TimerTone};
use reliable::{Channel, Key};

#[test]
fn discovery_and_frozen_crv16_crv17_refusal() -> Result<()> {
    assert_eq!(
        (VERSION, CRV17, CRV18, CRS2, CAPS, MAX_PACKET),
        (18, 512, 1024, 2048, 4095, 1200)
    );
    assert_eq!(encode::query(4).unwrap().len(), 352);
    // A pre-CRS2 CRV18 peer must fail negotiation before any snapshot.
    let mut legacy = vec![0; 449];
    legacy[..4].copy_from_slice(b"CRV\0");
    legacy[4] = 1;
    legacy[13..15].copy_from_slice(&[18, 18]);
    legacy[15..19].copy_from_slice(&2047u32.to_le_bytes());
    legacy[19..27].copy_from_slice(&987u64.to_le_bytes());
    legacy[39..44].copy_from_slice(b"\x04Kite");
    let crc = crc32fast::hash(&legacy[..445]);
    legacy[445..].copy_from_slice(&crc.to_le_bytes());
    assert!(decode(&legacy).unwrap().hello().is_none());
    let reply = upgrade_reply(&legacy).context("CRS2 upgrade")?;
    assert!(
        decode(&reply)
            .unwrap()
            .rejection()
            .unwrap()
            .contains("CRS2")
    );
    for (v, caps) in [(16, 511u32), (17, 1023)] {
        for (kind, len) in [(1, 449usize), (10, 352)] {
            let mut bytes = vec![0; len];
            bytes[..4].copy_from_slice(b"CRV\0");
            bytes[4] = kind;
            bytes[13..15].copy_from_slice(&[v, v]);
            let at = if kind == 1 {
                bytes[15..19].copy_from_slice(&caps.to_le_bytes());
                bytes[39..44].copy_from_slice(b"\x04Kite");
                19
            } else {
                5
            };
            bytes[at..at + 8].copy_from_slice(&987u64.to_le_bytes());
            let crc = crc32fast::hash(&bytes[..len - 4]);
            bytes[len - 4..].copy_from_slice(&crc.to_le_bytes());
            let old = decode(&bytes).context("valid discovery")?;
            assert!(!old.is_query() && old.hello().is_none());
            let reply = upgrade_reply(&bytes).context("upgrade response")?;
            assert!(reply.len() < len);
            let refusal = decode(&reply).context("readable")?;
            assert_eq!(refusal.token, 987);
            assert!(refusal.rejection().unwrap().contains("requires CRV18"));
            bytes[15] ^= 1;
            assert!(upgrade_reply(&bytes).is_none());
        }
        let mut gameplay = encode::bye(TOKEN).unwrap();
        gameplay[3] = v;
        assert!(decode(&gameplay).is_none() && upgrade_reply(&gameplay).is_none());
    }
    Ok(())
}

#[test]
fn snapshot_lanes_idle_delta_and_unknown_timer() -> Result<()> {
    use TimerTone::*;
    assert_eq!(
        [
            Start,
            Split,
            Finish,
            PersonalBest,
            WorldRecord,
            SplitFaster,
            SplitSlower
        ]
        .map(|v| v as u8),
        [1, 2, 3, 4, 5, 6, 7]
    );
    assert_eq!(
        [
            Rewind::REWINDING,
            Rewind::FROZEN,
            Rewind::EXACT,
            Rewind::APPROX,
            Rewind::SLOT,
            Rewind::CROSSED_TP,
            Rewind::BEFORE_RESTART
        ],
        [1, 2, 4, 8, 16, 32, 64]
    );
    let map = world(0)?;
    let mut rx = Receiver::new(TOKEN);
    let mut tx = Sender::default();
    let mut a = Authoritative::default();
    for tick in 1..=12 {
        a.view.tick = tick;
        if tick == 2 {
            let hud = &mut a.view.hud;
            hud.target_delta_ms = Some(-340);
            hud.target_speed_delta = Some(95);
            hud.rewind = Rewind {
                back_deci_s: 12,
                available_deci_s: 300,
                stage: 4,
                flags: 127,
            };
            a.view.widgets.1 = carve_ext_abi::JumpStats {
                strafes: 3,
                air_ticks: 71,
                flags: 1,
                ..Default::default()
            };
        }
        if tick >= 4 {
            a.view.timer_tone = Some((
                tick,
                TimerTone::ALL[(tick as usize - 4) % TimerTone::ALL.len()],
            ));
        }
        let mut packet = Packet::new();
        let stats = tx
            .send(TOKEN, &a.view, &a.io, rx.last(), |p| packet = p.clone())
            .context("snapshot")?;
        assert_eq!(stats.packets, 1);
        assert_eq!(&packet[..5], b"CRV\x12\x06");
        match tick {
            1 => assert_eq!(packet.len(), 43),
            2 => {
                assert_eq!(packet.len(), 63);
                assert_eq!(&packet[28..32], &[0, 0, 128, 7]);
                assert_eq!(&packet[32..36], &(-340i32).to_le_bytes());
                assert_eq!(&packet[36..40], &95i32.to_le_bytes());
                assert_eq!(&packet[40..48], &[12, 0, 44, 1, 4, 0, 255, 1]);
                assert_eq!(&packet[48..56], &[0, 0, 0, 4, 3, 71, 0, 1]);
            }
            3 => {
                assert_eq!(packet.len(), 39);
                assert_eq!(packet[21], 129);
            }
            11 | 12 => {
                packet[37] = if tick == 11 { 8 } else { 201 };
                assert_eq!(TimerTone::decode(packet[37]), None);
                a.view.timer_tone = Some((tick, Split));
            }
            _ => {
                assert_eq!(packet.len(), 47);
                assert_eq!(packet[37], (tick - 3) as u8);
            }
        }
        assert_eq!(
            rx.accept(&map, &decode(&packet).unwrap())
                .context("roundtrip")?,
            a
        );
    }
    Ok(())
}

#[test]
fn reliable_limits_and_unknown_ack() -> Result<()> {
    use Key::*;
    let keys = [
        Manifest, Course, Widgets, Menu, Select, Transition, Prepared, Navigate, Session, Hub,
        ChatMap, Subscribe, Group, Sheet, Ask, Context, Slots, Ribbon, Personal,
    ];
    assert_eq!(Key::ALL, keys);
    // Future Ask lanes cannot accidentally trigger a legacy menu action.
    let mut update = reliable::Update {
        key: Ask,
        generation: 1,
        value: Some(vec![9, 0, 0, 0, 3]),
    };
    assert!(menu::Selection::from_update(&update).is_none());
    update.key = Select;
    let legacy = menu::Selection::from_update(&update).context("legacy select")?;
    assert_eq!((legacy.generation, legacy.digit), (9, 3));
    assert_eq!(
        keys.map(Key::cap),
        [
            4096, 73728, 4096, 4096, 16, 512, 16, 82, 512, 4096, 4096, 8, 8192, 4096, 128, 1024,
            2048, 512, 1024
        ]
    );
    for (i, key) in keys.into_iter().enumerate() {
        assert_eq!(key as usize, if i == 18 { 19 } else { i });
        let mut tx = Channel::default();
        let mut rx = Channel::default();
        let server = matches!(key, Select | Prepared | Navigate | Subscribe | Ask);
        let size = key.cap();
        assert!(tx.publish(key, Some(vec![0; size + 1].into())).is_err());
        let original: std::sync::Arc<[u8]> = vec![42; size].into();
        let generation = tx.publish(key, Some(original.clone()))?;
        assert_eq!(tx.share(key, &original)?, generation);
        let mut delivered = 0;
        for tick in 1..=16 {
            // Periodic directory publications must preserve partial ACKs,
            // including the completed state, for every peer sharing the Arc.
            assert_eq!(tx.share(key, &original)?, generation);
            let mut packets = Vec::new();
            tx.emit(TOKEN, tick, false, |p| packets.push(p.clone()))
                .unwrap();
            for mut packet in packets {
                assert!(packet.len() <= 1051);
                let p = decode(&packet).unwrap();
                assert!(rx.receive(&p, !server).is_err());
                let response = rx.receive(&p, server)?;
                if let Some(update) = response.update {
                    assert_eq!(update.key, key);
                    assert_eq!(update.value.unwrap(), vec![42; size]);
                    delivered += 1;
                }
                let ack = response.ack.unwrap();
                assert_eq!(ack.len(), 38);
                tx.receive(&decode(&ack).unwrap(), !server)?;
                assert_eq!(packet[13], key as u8);
                packet[13] = 18;
                assert!(
                    rx.receive(&decode(&packet).unwrap(), server)?
                        .update
                        .is_none()
                );
                packet[13] = 255;
                let ignored = rx.receive(&decode(&packet).unwrap(), server)?;
                assert!(ignored.update.is_none());
                let ack = ignored.ack.context("unknown key acknowledged")?;
                assert_eq!(ack[13], 255);
                assert_eq!(
                    u128::from_le_bytes(ack[18..34].try_into()?),
                    1 << packet[22]
                );
                assert!(
                    tx.receive(&decode(&ack).unwrap(), !server)?
                        .update
                        .is_none()
                );
            }
        }
        assert!(tx.settled());
        assert_eq!(delivered, 1);
    }
    Ok(())
}

#[test]
fn tlv_skip_column_fallback_and_notice_bytes() -> Result<()> {
    let c = CourseContext {
        map: "bright".try_into()?,
        tier: Some(3),
        track: 1,
        style: carve_sim::Style::HalfSideways,
        interval_ns: 15_000_000,
        max_velocity: 3500.,
        holder: Some("Kite".try_into()?),
        wr_ns: Some(1200),
        pb_ns: Some(2000),
        stage: 4,
        stage_wr_ns: Some(51),
        stage_pb_ns: Some(55),
        rank: Some((3, 45)),
        spectators: 2,
        prespeed_limit: Some(300.),
        finish: Some(TimerTone::PersonalBest),
        rank_gain: Some(3),
        invalid_prespeed: false,
    };
    let raw = c.encode().context("card")?;
    assert_eq!(&raw[..9], b"\x01\x06\0bright");
    let mut cursor = 0;
    for (i, n) in [6, 1, 2, 1, 4, 4, 8, 4, 8, 8, 2, 8, 8, 2, 4, 1, 4]
        .into_iter()
        .enumerate()
    {
        assert_eq!(raw[cursor..cursor + 3], [i as u8 + 1, n, 0]);
        cursor += 3 + usize::from(n);
    }
    assert_eq!((cursor, raw.len()), (126, 126));
    assert_eq!(CourseContext::decode(&raw), Some(c));
    for n in 0..raw.len() {
        if let Some(short) = CourseContext::decode(&raw[..n]) {
            assert_eq!(short.encode().as_deref(), Some(&raw[..n]));
        }
    }
    let invalid = CourseContext {
        finish: None,
        rank_gain: None,
        invalid_prespeed: true,
        ..c
    };
    let msg = invalid.encode().context("invalid")?;
    assert_eq!(&msg[msg.len() - 3..], &[18, 0, 0]);
    assert_eq!(CourseContext::decode(&msg), Some(invalid));
    // Omitting board identity must not fabricate a default track/style.
    for range in [0..9, 13..18, 18..22, 22..29, 29..36] {
        let mut missing = raw.to_vec();
        missing.drain(range);
        assert!(CourseContext::decode(&missing).is_none());
    }
    let mut newer = raw.to_vec();
    newer.splice(9..9, [252, 4, 0, 1, 2, 3, 4]);
    assert_eq!(CourseContext::decode(&newer), Some(c));
    newer.extend([254, 5, 0, 1]);
    assert!(CourseContext::decode(&newer).is_none());
    assert!(CourseContext::decode(&[&raw[..], &raw[..]].concat()).is_none());
    use menu::Column;
    for (tag, col) in [
        Column::Text,
        Column::Number,
        Column::Time,
        Column::Delta,
        Column::Badge,
    ]
    .into_iter()
    .enumerate()
    {
        assert_eq!(Column::decode(tag as u8), col);
        assert_eq!(col as usize, tag);
    }
    for tag in 5..=255 {
        assert_eq!(Column::decode(tag), Column::Text);
    }
    use NoticeTone::*;
    let tones = [
        Plain, Reply, Error, Split, Finish, PB, WR, GroupUp, Vote, MapChange, Critical,
    ];
    for (i, tone) in tones.into_iter().enumerate() {
        let mut out = ordered::Outbox::default();
        assert!(out.push_tone("ok".try_into()?, Default::default(), tone));
        let mut packet = Packet::new();
        out.emit(TOKEN, 1, 8, |p| packet = p.clone()).unwrap();
        assert_eq!(&packet[18..], &[i as u8, 2, b'o', b'k', 0]);
        for tag in [i as u8, 255] {
            let mut rx = ordered::Inbox::default();
            packet[18] = tag;
            assert!(rx.receive(&decode(&packet).unwrap()).is_some());
            assert_eq!(
                rx.latest().unwrap().tone,
                if tag == 255 { Plain } else { tone }
            );
        }
    }
    Ok(())
}

fn row(id: u16) -> Result<world::DirectoryRow> {
    Ok(world::DirectoryRow {
        channel_id: id,
        epoch: u32::from(id) * 2,
        state: world::DirectoryState::Active,
        flags: world::flags::CHANNEL,
        players: 2,
        capacity: 500,
        tier: Some(3),
        label: "Start".try_into()?,
        map: Some("sky".try_into()?),
    })
}

#[test]
fn public_directory_lengths_extensions_duplicates_and_unknown_state() -> Result<()> {
    use world::*;
    let mut hub = HubSummary {
        landing: 1,
        total: 14,
        hidden_rooms: 2,
        ..Default::default()
    };
    hub.worlds.push(row(1)?);
    hub.worlds.push(row(2)?); // same stem, different epochs
    let mut wire = hub.encode().context("shared")?.to_vec();
    assert_eq!(&wire[..12], &[1, 1, 0, 14, 0, 0, 0, 2, 0, 0, 0, 2]);
    assert_eq!(
        &wire[12..30],
        &[24, 0, 1, 0, 2, 0, 0, 0, 2, 1, 0, 2, 0, 244, 1, 3, 5, b'S']
    );
    assert_eq!(HubSummary::decode(&wire), Some(hub.clone()));
    for n in 0..wire.len() {
        assert!(HubSummary::decode(&wire[..n]).is_none());
    }
    wire.splice(38..38, [6, 9, 17]);
    wire[12] += 3;
    assert_eq!(HubSummary::decode(&wire), Some(hub.clone()));
    wire[20] = DirectoryState::Draining as u8;
    let waking = HubSummary::decode(&wire).context("draining")?;
    assert_eq!(
        waking.worlds[0].navigate(0, 0, 0),
        Some(Navigate::Channel(1))
    );
    wire[20] = 255;
    let future = HubSummary::decode(&wire).context("unknown lifecycle")?;
    assert_eq!(future.worlds[0].state, DirectoryState::Draining);
    assert_eq!(future.worlds[0].navigate(0, 0, u32::MAX), None);
    assert_eq!(
        future.worlds[1].navigate(0, 1, 0),
        Some(Navigate::Channel(2))
    );
    wire[45..49].copy_from_slice(&2u32.to_le_bytes());
    assert!(HubSummary::decode(&wire).is_none());
    wire[12] = 1;
    assert!(HubSummary::decode(&wire).is_none());
    for w in &mut hub.worlds {
        w.epoch = 0;
        w.flags |= flags::LOCKED;
        w.state = DirectoryState::Dormant;
        w.players = 0;
        w.map = None;
    }
    let raw = hub.encode().context("dormant")?;
    assert_eq!(HubSummary::decode(&raw), Some(hub.clone()));
    assert_eq!(hub.worlds[1].navigate(9, 1, 1), None);
    assert_eq!(hub.worlds[1].navigate(9, 1, 2), Some(Navigate::Channel(2)));
    hub.worlds[1].channel_id = 1;
    assert!(hub.encode().is_none());
    Ok(())
}

#[test]
fn all_32_channels_and_full_personal_fit_without_dropping_destinations() -> Result<()> {
    use world::*;
    let mut h = HubSummary {
        landing: u16::MAX,
        total: u32::MAX,
        hidden_rooms: u16::MAX,
        recommended: "r".repeat(80).as_str().try_into().ok().context("size")?,
        address: "a".repeat(80).as_str().try_into().ok().context("size")?,
        ..Default::default()
    };
    let mut p = Personal {
        viewer_caps: u32::MAX,
        ..Default::default()
    };
    for i in 1..=5 {
        p.party.push(Member {
            name: "n".repeat(48).as_str().try_into().ok().context("size")?,
            session: SessionId(i),
            epoch: if i == 1 { 0 } else { 500 },
        });
    }
    for i in 1..=32 {
        let mut r = row(i)?;
        r.label = "z".repeat(32).as_str().try_into().ok().context("size")?;
        r.map = Some(
            "m".repeat(if i == 1 { 92 } else { 72 })
                .as_str()
                .try_into()
                .ok()
                .context("size")?,
        );
        h.worlds.push(r.clone());
        if i <= 8 {
            r.flags = flags::PRIVATE | flags::UNLISTED;
            r.map = Some(
                "m".repeat(if i == 1 { 52 } else { 40 })
                    .as_str()
                    .try_into()
                    .ok()
                    .context("size")?,
            );
            p.private_worlds.push(r);
        }
    }
    let shared = h.encode().context("max public")?;
    let personal = p.encode().context("max personal")?;
    assert_eq!((shared.len(), personal.len()), (4096, 1024));
    assert_eq!(HubSummary::decode(&shared), Some(h.clone()));
    assert_eq!(Personal::decode(&personal), Some(p.clone()));
    for w in h.worlds.iter_mut().chain(&mut p.private_worlds) {
        w.map = Some("x".repeat(TEXT).as_str().try_into().ok().context("size")?);
    }
    let decoded = HubSummary::decode(&h.encode().context("maximal hints")?).context("shared")?;
    let private = Personal::decode(&p.encode().context("maximal hints")?).context("authorized")?;
    assert_eq!(
        (decoded.worlds.len(), private.private_worlds.len()),
        (32, 8)
    );
    assert_eq!(private.party, p.party);
    for (w, original) in decoded
        .worlds
        .iter()
        .chain(&private.private_worlds)
        .zip(h.worlds.iter().chain(&p.private_worlds))
    {
        assert!(w.map.is_none() || w.map == original.map);
        assert_eq!((w.epoch, w.label), (original.epoch, original.label));
    }
    Ok(())
}

#[test]
fn channel_navigation_and_signed_room_scope() -> Result<()> {
    use world::Navigate;
    let channel = Navigate::Channel(0x4567);
    assert_eq!(channel.encode().as_ref(), &[6, 0x67, 0x45]);
    assert_eq!(Navigate::decode(&channel.encode()), Some(channel));
    for raw in [&[6, 0, 0][..], &[6, 9], &[6, 9, 0, 1]] {
        assert_eq!(Navigate::decode(raw), None);
    }
    let signer = auth::ServerKey::generate()?;
    let viewer = SessionId(u32::MAX);
    let invite = signer.room_invite(45, viewer, 100, 50)?;
    let wire = Navigate::Invite(invite).encode();
    assert_eq!(wire.len(), 82);
    assert_eq!(&wire[..10], &[5, 4, 45, 0, 0, 0, 255, 255, 255, 255]);
    assert_eq!(Navigate::decode(&wire), Some(Navigate::Invite(invite)));
    assert_eq!(auth::Invite::from_hex(&invite.hex())?, invite);
    assert_eq!(invite.verify_room(signer.public(), 149, viewer)?, 45);
    assert!(invite.verify(signer.public(), 149).is_err());
    assert!(invite.verify_room(signer.public(), 150, viewer).is_err());
    assert!(
        invite
            .verify_room(signer.public(), 100, SessionId(1))
            .is_err()
    );
    assert!(
        invite
            .verify_room(auth::ServerKey::generate()?.public(), 100, viewer)
            .is_err()
    );
    for i in 1..wire.len() {
        let mut raw = wire.to_vec();
        raw[i] ^= 1;
        if let Some(Navigate::Invite(other)) = Navigate::decode(&raw) {
            assert!(other.verify_room(signer.public(), 100, viewer).is_err());
        }
    }
    Ok(())
}
