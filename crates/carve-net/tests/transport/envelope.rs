//! Frozen values are independent of the current encoder's enum order.
use super::*;
use carve_net::{Rewind, TimerTone};
use reliable::{Channel, Key};

#[test]
fn discovery_and_frozen_crv16_crv17_refusal() -> Result<()> {
    assert_eq!(
        (VERSION, CRV17, CRV18, CRS2, CRV19, CRV20, CAPS, MAX_PACKET),
        (20, 512, 1024, 2048, 4096, 8192, 16383, 1200)
    );
    assert_eq!(encode::query(4).unwrap().len(), 448);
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
            .text
            .contains("CRS2")
    );
    for (v, caps) in [(16, 511u32), (17, 1023), (18, 4095), (19, 8191)] {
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
            assert!(refusal.rejection().unwrap().text.contains("requires CRV20"));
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
            a.view.widgets.0[7][2] = 0x01004703;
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
        assert_eq!(&packet[..5], b"CRV\x14\x06");
        match tick {
            1 => assert_eq!(packet.len(), 42),
            2 => {
                assert_eq!(packet.len(), 62);
                assert_eq!(&packet[28..32], &[0, 0, 128, 7]);
                assert_eq!(&packet[32..36], &(-340i32).to_le_bytes());
                assert_eq!(&packet[36..40], &95i32.to_le_bytes());
                assert_eq!(&packet[40..48], &[12, 0, 44, 1, 4, 0, 255, 1]);
                assert_eq!(&packet[48..55], &[0, 0, 128, 3, 71, 0, 1]);
            }
            3 => {
                assert_eq!(packet.len(), 38);
                assert_eq!(packet[21], 129);
            }
            11 | 12 => {
                packet[36] = if tick == 11 { 8 } else { 201 };
                assert_eq!(TimerTone::decode(packet[36]), None);
                if tick == 11 {
                    assert!(rx.accept(&map, &decode(&packet).unwrap()).is_none());
                    packet[36] = Start as u8;
                } else {
                    a.view.timer_tone = Some((tick, Split));
                }
            }
            _ => {
                assert_eq!(packet.len(), 46);
                assert_eq!(packet[36], (tick - 3) as u8);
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
        Manifest, Course, Widgets, Transition, Prepared, Navigate, Session, Hub, ChatMap,
        Subscribe, Sheet, Ask, Context,
    ];
    assert_eq!(Key::ALL, keys);
    assert!(menu::Ask::decode(&[9, 0, 0, 0, 3]).is_none());
    assert_eq!(
        keys.map(Key::cap),
        [
            4096, 73728, 4096, 512, 16, 8, 512, 4096, 4096, 8, 4096, 128, 1024
        ]
    );
    assert_eq!(
        keys.map(Key::tag),
        [0, 1, 2, 5, 6, 7, 8, 9, 10, 11, 13, 14, 15]
    );
    for (i, key) in keys.into_iter().enumerate() {
        assert_eq!(key.index(), i);
        let mut tx = Channel::default();
        let mut rx = Channel::default();
        let server = matches!(key, Prepared | Navigate | Subscribe | Ask);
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
        historical: false,
        world_epoch: 0,
        view_epoch: 0,
        attempt: None,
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
    let mut retired = raw.to_vec();
    retired.extend([20, 3, 0, 0xff, 1, 2, 20, 0, 0]);
    assert_eq!(CourseContext::decode(&retired), Some(c));
    let live = CourseContext {
        world_epoch: 5,
        view_epoch: 7,
        ..c
    };
    let wire = live.encode().context("epoch tags")?;
    assert_eq!(
        &wire[raw.len()..],
        &[21, 4, 0, 5, 0, 0, 0, 22, 4, 0, 7, 0, 0, 0]
    );
    assert_eq!(CourseContext::decode(&wire), Some(live));
    for serial in [0, u64::MAX] {
        let run = CourseContext {
            attempt: Some(serial),
            ..live
        };
        let latest = run.encode().context("attempt tag")?;
        assert_eq!(&latest[..wire.len()], &wire[..]);
        assert_eq!(&latest[wire.len()..wire.len() + 3], &[23, 8, 0]);
        assert_eq!(CourseContext::decode(&latest), Some(run));
        assert!(CourseContext::decode(&[&latest[..], &latest[wire.len()..]].concat()).is_none());
        assert!(CourseContext::decode(&latest[..latest.len() - 1]).is_none());
    }
    for tag in [21, 22, 23] {
        assert!(CourseContext::decode(&[&wire[..], &[tag, 4, 0, 9, 0, 0, 0]].concat()).is_none());
    }
    let mut view = View {
        world_epoch: 5,
        view_epoch: 7,
        ..Default::default()
    };
    assert!(live.matches(&view));
    view.view_epoch += 1;
    assert!(!live.matches(&view));
    view.view_epoch -= 1;
    view.world_epoch += 1;
    assert!(!live.matches(&view));
    assert!(!c.matches(&view));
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
    let legacy = CourseContext {
        historical: true,
        ..c
    };
    let tagged = legacy.encode().context("historical")?;
    assert_eq!(&tagged[raw.len()..], &[19, 0, 0]);
    assert_eq!(CourseContext::decode(&tagged), Some(legacy));
    assert_eq!(CourseContext::decode(&tagged[..raw.len()]), Some(c));
    assert!(CourseContext::decode(&[&tagged[..], &[19, 0, 0]].concat()).is_none());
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
        Plain, Reply, Error, Split, Finish, PB, WR, Vote, MapChange, Critical,
    ];
    for (i, tone) in [0u8, 1, 2, 3, 4, 5, 6, 8, 9, 10].into_iter().zip(tones) {
        let mut out = ordered::Outbox::default();
        assert!(out.push_tone("ok".try_into()?, Default::default(), tone));
        let mut packet = Packet::new();
        out.emit(TOKEN, 1, 8, |p| packet = p.clone()).unwrap();
        assert_eq!(&packet[18..], &[i, 2, b'o', b'k', 0]);
        for tag in [i, 255] {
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
        ..Default::default()
    };
    hub.worlds.push(row(1)?);
    hub.worlds.push(row(2)?); // same stem, different epochs
    let mut wire = hub.encode().context("shared")?.to_vec();
    assert_eq!(&wire[..8], &[1, 1, 0, 14, 0, 0, 0, 2]);
    assert_eq!(
        &wire[8..26],
        &[24, 0, 1, 0, 2, 0, 0, 0, 2, 1, 0, 2, 0, 244, 1, 3, 5, b'S']
    );
    assert_eq!(HubSummary::decode(&wire), Some(hub.clone()));
    for n in 0..wire.len() {
        assert!(HubSummary::decode(&wire[..n]).is_none());
    }
    wire.splice(34..34, [6, 9, 17]);
    wire[8] += 3;
    assert_eq!(HubSummary::decode(&wire), Some(hub.clone()));
    wire[16] = DirectoryState::Draining as u8;
    let waking = HubSummary::decode(&wire).context("draining")?;
    assert_eq!(waking.worlds[0].navigate(0), Some(Navigate::Channel(1)));
    wire[16] = 255;
    let future = HubSummary::decode(&wire).context("unknown lifecycle")?;
    assert_eq!(future.worlds[0].state, DirectoryState::Draining);
    assert_eq!(future.worlds[0].navigate(0), None);
    assert_eq!(future.worlds[1].navigate(0), Some(Navigate::Channel(2)));
    wire[41..45].copy_from_slice(&2u32.to_le_bytes());
    assert!(HubSummary::decode(&wire).is_none());
    wire[8] = 1;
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
    assert_eq!(hub.worlds[1].navigate(9), None);
    hub.worlds[1].flags &= !flags::LOCKED;
    assert_eq!(hub.worlds[1].navigate(9), Some(Navigate::Channel(2)));
    hub.worlds[1].channel_id = 1;
    assert!(hub.encode().is_none());
    Ok(())
}

#[test]
fn all_32_channels_fit_without_dropping_destinations() -> Result<()> {
    use world::*;
    let mut h = HubSummary {
        landing: u16::MAX,
        total: u32::MAX,
        ..Default::default()
    };
    for i in 1..=32 {
        let mut r = row(i)?;
        r.label = "z".repeat(32).as_str().try_into().ok().context("size")?;
        r.map = Some(
            "m".repeat(if i == 1 { 101 } else { 77 })
                .as_str()
                .try_into()
                .ok()
                .context("size")?,
        );
        h.worlds.push(r);
    }
    let shared = h.encode().context("max public")?;
    assert_eq!(shared.len(), 4096);
    assert_eq!(HubSummary::decode(&shared), Some(h.clone()));
    for w in &mut h.worlds {
        w.map = Some("x".repeat(TEXT).as_str().try_into().ok().context("size")?);
    }
    let decoded = HubSummary::decode(&h.encode().context("maximal hints")?).context("shared")?;
    assert_eq!(decoded.worlds.len(), 32);
    for (w, original) in decoded.worlds.iter().zip(&h.worlds) {
        assert!(w.map.is_none() || w.map == original.map);
        assert_eq!((w.epoch, w.label), (original.epoch, original.label));
    }
    Ok(())
}

#[test]
fn channel_navigation_rejects_retired_scopes() -> Result<()> {
    use world::Navigate;
    let channel = Navigate::Channel(0x4567);
    assert_eq!(channel.encode().as_ref(), &[6, 0x67, 0x45]);
    assert_eq!(Navigate::decode(&channel.encode()), Some(channel));
    for raw in [&[6, 0, 0][..], &[6, 9], &[6, 9, 0, 1]] {
        assert_eq!(Navigate::decode(raw), None);
    }
    for op in [0, 3, 4, 5] {
        for size in [3, 5, 9, 82] {
            let mut raw = vec![1; size];
            raw[0] = op;
            assert_eq!(Navigate::decode(&raw), None);
        }
    }
    Ok(())
}

#[test]
fn ballot_replacement_bounds_loss_direction_and_clock_wrap() -> Result<()> {
    use reliable::Extension;
    let lane = Extension::Ballot;
    assert_eq!(
        (lane as u8, lane.cap(), lane.from_client()),
        (28, 512, false)
    );
    let mut options = [VoteOption::default(); 5];
    options[0] = VoteOption {
        label: "Yes · Extend".try_into()?,
        votes: 3,
    };
    options[1] = VoteOption {
        label: "No · Vote next map".try_into()?,
        votes: 2,
    };
    let active = ballot::ActiveVote {
        extend: true,
        sample_tick: u32::MAX - 99,
        remaining_ticks: 3000,
        interval_ns: 10_000_000,
        my_vote: 1,
        count: 2,
        options,
    };
    let open = Ballot {
        world_epoch: 7,
        election_id: u32::MAX,
        active: Some(active),
    };
    let closed = Ballot {
        active: None,
        ..open
    };
    let next = Ballot {
        election_id: 0,
        active: Some(ballot::ActiveVote {
            extend: false,
            ..active
        }),
        ..open
    };
    assert_eq!(
        open.project(0, 100, Duration::ZERO).unwrap().seconds_left,
        28
    );
    assert_eq!(
        open.project(0, 0, Duration::from_secs(8))
            .unwrap()
            .seconds_left,
        21
    );
    assert_eq!(
        open.project(0, 0, Duration::from_secs(90))
            .unwrap()
            .seconds_left,
        0
    );
    assert!(closed.project(0, 0, Duration::ZERO).is_none());
    for ballot in [open, closed, next] {
        let wire = ballot.encode().context("ballot")?;
        assert_eq!(Ballot::decode(&wire), Some(ballot));
        assert_eq!(&wire[..5], &[1, 7, 0, 0, 0]);
        for n in 0..wire.len() {
            assert!(Ballot::decode(&wire[..n]).is_none());
        }
        let mut bad = wire.to_vec();
        bad.push(0);
        assert!(Ballot::decode(&bad).is_none());
        for i in 0..wire.len() {
            for mask in [1, 0x80, 0xff] {
                let mut mutated = wire.to_vec();
                mutated[i] ^= mask;
                if let Some(value) = Ballot::decode(&mutated) {
                    assert_eq!(value.encode().as_deref(), Some(mutated.as_slice()));
                }
            }
        }
    }
    let mut tx = Channel::server();
    let mut rx = Channel::default();
    assert!(tx.publish_extension(lane, vec![0; 513].into()).is_err());
    let mut held: Vec<Packet> = vec![];
    for (i, value) in [open, closed, next].into_iter().enumerate() {
        tx.publish_extension(lane, value.encode().context("encode")?)?;
        let mut packets = vec![];
        tx.emit(TOKEN, 100 * i as u32, true, |p| packets.push(p.clone()));
        // Lose the first transmission, inspect a retransmission.
        tx.emit(TOKEN, 100 * i as u32 + 90, true, |p| {
            packets.push(p.clone())
        });
        assert_eq!(packets.len(), 2);
        let mut wire = packets.pop().context("retry")?;
        let generation = [u32::MAX - 1, u32::MAX, 1][i];
        wire[14..18].copy_from_slice(&generation.to_le_bytes());
        let p = decode(&wire).context("packet")?;
        assert!(rx.receive(&p, true).is_err());
        let response = rx.receive(&p, false)?;
        assert!(response.ack.is_some());
        let (key, bytes) = response.extension.context("missing replacement")?;
        assert_eq!(key, lane);
        assert_eq!(Ballot::decode(&bytes), Some(value));
        assert!(rx.receive(&p, false)?.extension.is_none());
        for old in &held {
            assert!(
                rx.receive(&decode(old).unwrap(), false)?
                    .extension
                    .is_none()
            );
        }
        held.push(wire);
    }
    Ok(())
}
