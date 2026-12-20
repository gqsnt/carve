use anyhow::{Context, Result};
use carve_net::{
    SessionId, decode,
    reliable::{Channel, Extension},
    watch::*,
};

#[test]
fn presentation_directions_caps_selective_acks_and_inactive_recovery() -> Result<()> {
    for (lane, tag, cap, from_client) in [
        (Extension::WatchAsk, 24, 64, true),
        (Extension::WatchMeta, 25, 4096, false),
        (Extension::WatchSamples, 26, 2048, false),
        (Extension::RunStatus, 27, 128, false),
    ] {
        assert_eq!(
            (lane as u8, lane.cap(), lane.from_client()),
            (tag, cap, from_client)
        );
        let (mut tx, mut rx) = (Channel::default(), Channel::default());
        for len in [0, cap + 1] {
            assert!(tx.publish_extension(lane, vec![0; len].into()).is_err());
        }
        let generation = tx.publish_extension(lane, vec![8; cap].into())?;
        let mut fragments = vec![];
        tx.emit(9, 43, false, |p| fragments.push(p.clone()))
            .context("fragments")?;
        let mut delivered = 0;
        for (i, p) in fragments.iter().enumerate().rev() {
            assert_eq!(p[13], tag);
            let f = decode(p).context("packet")?;
            assert!(rx.receive(&f, !from_client).is_err());
            let response = rx.receive(&f, from_client)?;
            if let Some((ext, value)) = response.extension {
                assert_eq!(ext, lane);
                assert_eq!(value, vec![8; cap]);
                delivered += 1;
            }
            let ack = response.ack.context("ack")?;
            tx.receive(&decode(&ack).context("packet")?, !from_client)?;
            let mut raw = p.clone();
            raw[13] = 254;
            let response = rx.receive(&decode(&raw).context("unknown")?, from_client)?;
            assert!(response.extension.is_none() && response.update.is_none());
            let ack = response.ack.context("selective ack")?;
            assert_eq!(ack[13], 254);
            assert_eq!(u128::from_le_bytes(ack[18..34].try_into()?), 1 << i);
        }
        assert_eq!(delivered, 1);
        assert!(tx.settled());
        tx.retire_extension(lane);
        let recover = Channel::recover(9).context("recover")?;
        tx.receive(&decode(&recover).context("packet")?, !from_client)?;
        assert!(!tx.sending(lane));
        assert_ne!(tx.publish_extension(lane, vec![1].into())?, generation);
    }
    Ok(())
}

#[test]
fn overlapping_windows_do_not_overwrite_unacknowledged_metadata() -> Result<()> {
    let (mut tx, mut rx) = (Channel::server(), Channel::default());
    let mut m = WatchMeta {
        generation: 1,
        world_epoch: 2,
        view_epoch: 8,
        holder_name: "Ana".try_into()?,
        selector: Selector::Rank(351),
        total_ns: 92_555_123_456,
        last: 5555,
        ..Default::default()
    };
    m.stage_ticks.extend(1..=STAGES as u32);
    let meta = m.encode().context("meta")?;
    assert_eq!(WatchMeta::decode(&meta), Some(m.clone()));
    assert!(meta.len() > 2048 && meta.len() <= 4096);
    for len in 0..meta.len() {
        assert!(WatchMeta::decode(&meta[..len]).is_none());
    }
    let mut bad = meta.to_vec();
    bad[0] = 2;
    assert!(WatchMeta::decode(&bad).is_none());
    m.stage_ticks[511] = m.last + 1;
    assert!(m.encode().is_none());
    m.stage_ticks[511] = 1;
    assert!(m.encode().is_none());
    tx.publish_extension(Extension::WatchMeta, meta.clone())?;
    let mut window = WatchSamples {
        generation: 1,
        world_epoch: 2,
        ..Default::default()
    };
    assert!(window.encode().is_none());
    window.samples.extend((0..32).map(|i| Sample {
        after: 451.2 + i as f32,
        z: -53.01,
        air: true,
        ..Default::default()
    }));
    window.launch = Some(Launch {
        speed: 245.13,
        z: -14.,
        peak: 45.,
        air: 56,
        strafes: 3,
        gain: 56.2,
        cap: 785.,
        gaining: 42,
    });
    let bytes = window.encode().context("samples")?;
    assert!(bytes.len() < 1024);
    assert_eq!(WatchSamples::decode(&bytes), Some(window.clone()));
    for len in 0..bytes.len() {
        assert!(WatchSamples::decode(&bytes[..len]).is_none());
    }
    let mut bad = bytes.to_vec();
    bad[0] = 2;
    assert!(WatchSamples::decode(&bad).is_none());
    bad[0] = 1;
    bad[13] = 33;
    assert!(WatchSamples::decode(&bad).is_none());
    window.base_tick = 1;
    assert!(window.encode().is_none());
    window.launch = None;
    let mut received = 0;
    let mut batches = 0;
    for tick in 1..=160 {
        window.base_tick = tick;
        tx.publish_extension(Extension::WatchSamples, window.encode().context("encode")?)?;
        let mut packets = vec![];
        tx.emit(21, tick, false, |p| packets.push(p.clone()))
            .context("emit")?;
        for p in packets {
            if tick == 1 && p[13] == 25 && p[22] == 1 {
                continue;
            }
            if p[13] == 26 && tick % 3 == 0 {
                continue;
            }
            let response = rx.receive_at(&decode(&p).context("decode")?, false, tick)?;
            if let Some((lane, value)) = response.extension {
                match lane {
                    Extension::WatchMeta => {
                        assert_eq!(value, &*meta);
                        received += 1;
                    }
                    Extension::WatchSamples => {
                        let batch = WatchSamples::decode(&value).context("valid samples")?;
                        assert_eq!(batch.base_tick, tick);
                        batches += 1;
                    }
                    _ => anyhow::bail!("unexpected presentation"),
                }
            }
            let ack = response.ack.context("ack")?;
            tx.receive_at(&decode(&ack).context("packet")?, true, tick)?;
        }
    }
    assert_eq!(received, 1);
    assert_eq!(batches, 107);
    assert!(tx.settled());
    window.samples[2].air_cap = f32::NAN;
    assert!(window.encode().is_none());
    Ok(())
}

#[test]
fn all_selectors_and_strict_opt_in_round_trip() -> Result<()> {
    for ssj_enabled in [false, true] {
        let ask = WatchAsk { ssj_enabled };
        assert_eq!(WatchAsk::decode(&ask.encode()), Some(ask));
    }
    for bytes in [&[2, 1][..], &[1, 2], &[1], &[1, 1, 1], &[]] {
        assert!(WatchAsk::decode(bytes).is_none());
    }
    for selector in [
        Selector::Wr,
        Selector::Pr,
        Selector::Rank(1_000_000),
        Selector::Group(1),
        Selector::Group(6),
        Selector::Next,
        Selector::Archive,
        Selector::Saved(1),
        Selector::Saved(3),
        Selector::Live(SessionId(4)),
    ] {
        let live = matches!(selector, Selector::Live(_));
        let m = WatchMeta {
            generation: 7,
            selector,
            holder_name: "Río".try_into()?,
            total_ns: if live { 0 } else { 456 },
            ping_ms: live.then_some(20),
            pr_ns: live.then_some(99),
            eligible_live_count: u16::from(live),
            ..Default::default()
        };
        let mut bytes = m.encode().context("meta")?.to_vec();
        assert_eq!(WatchMeta::decode(&bytes), Some(m));
        bytes.push(0);
        assert!(WatchMeta::decode(&bytes).is_none());
    }
    Ok(())
}
