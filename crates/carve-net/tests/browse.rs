use anyhow::{Context, Result};
use carve_net::{
    Name, Text,
    browse::*,
    decode,
    menu::Selector,
    reliable::{Channel, Extension},
};

fn records(jump: Jump) -> Ask {
    Ask::Records {
        map: Text::from("surf_test").unwrap(),
        board: Selector::default(),
        jump,
    }
}

#[test]
fn requests_are_bounded_versioned_and_directional() -> Result<()> {
    for ask in [
        Ask::Catalog {
            channel: Some(1),
            tiers: 0x101,
            query: Name::from("srf").unwrap(),
            page: 2,
        },
        records(Jump::Wr),
        records(Jump::Pr),
        records(Jump::Next),
        records(Jump::Page(700)),
        records(Jump::Search(Name::from("λ").unwrap())),
        records(Jump::Group(6)),
        records(Jump::Rank(5001)),
        Ask::Status,
        Ask::Leave,
        Ask::Solo(Text::from("bhop_test").unwrap()),
        Ask::SpecRecord {
            generation: 3,
            row_index: 9,
            paused: true,
        },
        Ask::ToggleGhostRecord {
            generation: 20,
            row_index: 0,
        },
    ] {
        let q = Request { serial: 42, ask };
        let bytes = q.encode().context("valid request")?;
        assert_eq!(Request::decode(&bytes), Some(q));
        for i in 0..bytes.len() {
            assert!(Request::decode(&bytes[..i]).is_none());
        }
        let mut junk = bytes.to_vec();
        junk.push(1);
        assert!(Request::decode(&junk).is_none());
        junk.pop();
        junk[0] += 1;
        assert!(Request::decode(&junk).is_none());
        let mut tx = Channel::default();
        tx.publish_extension(Extension::BrowseAsk, bytes.clone())?;
        let mut rx = Channel::server();
        tx.emit(42, 1, false, |p| {
            let frame = decode(p).unwrap();
            assert!(rx.receive(&frame, false).is_err());
            assert_eq!(
                rx.receive(&frame, true).unwrap().extension,
                Some((Extension::BrowseAsk, bytes.to_vec()))
            );
            assert!(rx.receive(&frame, true).unwrap().extension.is_none());
        })
        .context("request packet")?;
    }
    for ask in [
        records(Jump::Group(7)),
        records(Jump::Rank(0)),
        records(Jump::Search(Name::new())),
        Ask::Catalog {
            channel: None,
            tiers: 0x200,
            query: Name::new(),
            page: 1,
        },
        Ask::SpecRecord {
            generation: 1,
            row_index: 9,
            paused: false,
        },
        Ask::SpecRecord {
            generation: 0,
            row_index: 1,
            paused: true,
        },
        Ask::ToggleGhostRecord {
            generation: 1,
            row_index: 10,
        },
        Ask::Solo(Text::from("../bad").unwrap()),
    ] {
        assert!(Request { serial: 1, ask }.encode().is_none());
    }
    Ok(())
}

#[test]
fn maximum_catalog_reassembles_once_after_replacement_and_reordering() -> Result<()> {
    let p = Response {
        serial: 2,
        page: Page::Catalog(Box::new(Catalog {
            total: MAPS as u32,
            page: 1,
            board_label: Name::from("Main · Normal").unwrap(),
            rows: (0..MAPS)
                .map(|i| Map {
                    map: Text::from(&format!("{i:0192}")).unwrap(),
                    unavailable: i == MAPS - 1,
                    ..Default::default()
                })
                .collect(),
        })),
    };
    let bytes = p.encode().context("catalog")?;
    assert_eq!(Response::decode(&bytes), Some(p));
    let mut invalid = bytes.to_vec();
    *invalid.last_mut().context("missing availability bit")? = 2;
    assert!(Response::decode(&invalid).is_none());
    assert!(Response::decode(&[0; 8193]).is_none());
    let lane = Extension::Browse;
    let mut tx = Channel::server();
    for size in [0, lane.cap() + 1] {
        assert!(tx.publish_extension(lane, vec![0; size].into()).is_err());
    }
    let mut packets = vec![];
    for value in [vec![0x80; 4096].into(), bytes.clone()] {
        tx.publish_extension(lane, value)?;
        tx.emit(7, 3, false, |p| packets.push(p.clone()))
            .context("fragments")?;
    }
    let mut rx = Channel::default();
    let mut complete = 0;
    for frame in packets.iter().rev().chain(packets.iter()) {
        let p = decode(frame).context("valid packet")?;
        assert!(rx.receive(&p, true).is_err());
        let reply = rx.receive(&p, false)?;
        if let Some((ext, data)) = reply.extension {
            assert_eq!(ext, lane);
            assert_eq!(&data[..], &*bytes);
            complete += 1;
        }
        if let Some(ack) = reply.ack {
            tx.receive(&decode(&ack).context("ack")?, true)?;
        }
    }
    assert!(tx.settled());
    assert_eq!(complete, 1);
    Ok(())
}

#[test]
fn tied_rows_and_empty_boards_reject_inconsistent_snapshots() {
    assert_eq!(cutoffs(5001), [51, 251, 751, 1501, 2501, 5001]);
    let mut p = Records {
        generation: 5,
        map: Map {
            map: Text::from("bhop_test").unwrap(),
            ..Default::default()
        },
        page: 1,
        pages: 1,
        available_styles: RANKED,
        ..Default::default()
    };
    let response = |p: &Records| Response {
        serial: 1,
        page: Page::Records(Box::new(p.clone())),
    };
    let check = |p: &Records| {
        let v = response(p);
        let b = v.encode().unwrap();
        assert_eq!(Response::decode(&b), Some(v));
        for i in 0..b.len() {
            assert!(Response::decode(&b[..i]).is_none());
            let mut corrupted = b.to_vec();
            corrupted[i] = 0xff;
            let _ = Response::decode(&corrupted);
        }
    };
    check(&p);
    p.map.unavailable = true;
    assert!(response(&p).encode().is_none());
    p.map.unavailable = false;
    p.total = 2;
    p.map.wr_ns = Some(100);
    p.map.pr_ns = Some(100);
    p.pr_rank = Some(2);
    p.highlight_rank = Some(2);
    p.group_cutoffs = cutoffs(2);
    for rank in [1, 2] {
        p.rows.push(Row {
            rank,
            group: group(p.group_cutoffs, rank),
            player: Name::from("tie").unwrap(),
            elapsed_ns: 100,
            is_pr: rank == 2,
            record_token: u64::from(rank),
            ..Default::default()
        });
    }
    check(&p);
    p.rows[1].record_token = 1;
    assert!(response(&p).encode().is_none());
    p.rows[1].record_token = 2;
    p.rows[0].diff_ns = 3;
    assert!(response(&p).encode().is_none());
}

#[test]
fn fresh_searches_coalesce_without_overwriting_clicks_or_waiting_for_a_heartbeat() -> Result<()> {
    let mut q = Queue::default();
    let pick = |serial| Request {
        serial,
        ask: Ask::ToggleGhostRecord {
            generation: 1,
            row_index: 2,
        },
    };
    q.push(Request {
        serial: 1,
        ask: Ask::Status,
    })?;
    for serial in 2..40 {
        q.push(Request {
            serial,
            ask: records(Jump::Rank(serial)),
        })?;
    }
    for i in 40..47 {
        q.push(pick(i))?;
    }
    assert!(q.push(pick(47)).is_err());
    q.push(Request {
        serial: u32::MAX,
        ask: Ask::Status,
    })?;
    assert_eq!(q.take(true).context("search")?.serial, 39);
    assert!(q.take(true).is_none());
    for i in 40..47 {
        assert_eq!(q.take(false), Some(pick(i)));
    }
    assert!(q.is_empty());
    assert!(q.push(pick(0)).is_err());
    Ok(())
}

#[test]
fn clock_rebase_retries_only_missing_fragments_and_preserves_receipt() -> Result<()> {
    let mut tx = Channel::server();
    let mut rx = Channel::default();
    tx.publish_extension(Extension::Browse, vec![7; 2050].into())?;
    let mut packets = vec![];
    tx.emit(10, 360_000, false, |p| packets.push(p.clone()))
        .context("emit")?;
    assert_eq!(packets.len(), 3);
    for (i, p) in packets.iter().enumerate() {
        let response = rx.receive(&decode(p).context("fragment")?, false)?;
        assert_eq!(response.extension.is_some(), i == 2);
        if i != 2 {
            tx.receive(
                &decode(&response.ack.context("ack")?).context("packet")?,
                true,
            )?;
        }
    }
    tx.rebase(5);
    rx.rebase(0);
    packets.clear();
    tx.emit(10, 5, false, |p| packets.push(p.clone()))
        .context("retry")?;
    assert_eq!(packets.len(), 1);
    let response = rx.receive(&decode(&packets[0]).context("fragment")?, false)?;
    assert!(response.extension.is_none());
    tx.receive(
        &decode(&response.ack.context("ack")?).context("packet")?,
        true,
    )?;
    assert!(tx.settled());
    Ok(())
}

#[test]
fn leave_retires_even_a_full_queue_of_paused_actions() -> Result<()> {
    let mut q = Queue::default();
    for serial in 1..=8 {
        q.push(Request {
            serial,
            ask: Ask::ToggleGhostRecord {
                generation: 1,
                row_index: 0,
            },
        })?;
    }
    let leave = Request {
        serial: 9,
        ask: Ask::Leave,
    };
    q.push(leave)?;
    assert!(q.leaving());
    assert_eq!(q.take(true), Some(leave));
    assert!(q.is_empty());
    Ok(())
}
