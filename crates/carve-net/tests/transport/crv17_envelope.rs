//! Frozen values are independent of the current encoder's enum order.
use super::*;
use carve_sim::game::{Rewind, TimerTone};
use reliable::{Channel, Key};

#[test]
fn discovery_and_frozen_crv16_refusal() -> Result<()> {
    assert_eq!((VERSION, CRV17, CAPS, MAX_PACKET), (17, 512, 1023, 1200));
    assert_eq!(encode::query(4).unwrap().len(), 352);
    for (kind, len) in [(1, 449usize), (10, 352)] {
        let mut bytes = vec![0; len];
        bytes[..4].copy_from_slice(b"CRV\0");
        bytes[4] = kind;
        bytes[13..15].copy_from_slice(&[16, 16]);
        let at = if kind == 1 {
            bytes[15..19].copy_from_slice(&511u32.to_le_bytes());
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
        assert!(refusal.rejection().unwrap().contains("requires CRV17"));
        bytes[15] ^= 1;
        assert!(upgrade_reply(&bytes).is_none());
    }
    let mut gameplay = encode::bye(TOKEN).unwrap();
    gameplay[3] = 16;
    assert!(decode(&gameplay).is_none() && upgrade_reply(&gameplay).is_none());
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
            SplitSlower,
            GroupUp
        ]
        .map(|v| v as u8),
        [1, 2, 3, 4, 5, 6, 7, 8]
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
            a.view.timer_tone = Some((tick, TimerTone::ALL[(tick as usize - 4) % 8]));
        }
        let mut packet = Packet::new();
        let stats = tx
            .send(TOKEN, &a.view, &a.io, rx.last(), |p| packet = p.clone())
            .context("snapshot")?;
        assert_eq!(stats.packets, 1);
        assert_eq!(&packet[..5], b"CRV\x11\x06");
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
            12 => {
                packet[37] = 201;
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
        ChatMap, Subscribe, Group, Sheet, Ask, Context, Slots, Ribbon,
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
            2048, 512
        ]
    );
    for (i, key) in keys.into_iter().enumerate() {
        assert_eq!(key as usize, i);
        let mut tx = Channel::default();
        let mut rx = Channel::default();
        let server = matches!(key, Select | Prepared | Navigate | Subscribe | Ask);
        let size = key.cap();
        assert!(tx.publish(key, Some(vec![0; size + 1].into())).is_err());
        tx.publish(key, Some(vec![42; size].into()))?;
        let mut delivered = 0;
        for tick in 1..=16 {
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
