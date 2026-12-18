//! Frozen CRV20 witnesses. Complete clear envelopes, including padding,
//! CRCs and reliable headers. Session authentication is checked separately
//! with fresh keys. Only non-deterministic MACs, signatures and ephemeral
//! public keys are masked here, after the real handshake has succeeded.
mod support;
use anyhow::{Context, Result};
use carve_net::hud::{Anchor, Hints, ModeHint};
use carve_net::{
    menu::{Ask, Choice, Kind, Row, Selector, Sheet, Table},
    reliable::{Channel, Key},
    world::{Destination, HubSummary, Navigate, Prepared},
    *,
};
use carve_sim::{
    ContentIdentity, Mode, Physics, Player, Style, UserCmd, Vec3,
    game::{CourseRules, Map, Pose},
};
use std::sync::Arc;

const TOKEN: u64 = 0x0807060504030201;
const DEST: Destination = Destination {
    serial: 31,
    world_epoch: 9,
};
fn hello() -> Hello {
    Hello {
        min_version: 20,
        max_version: 20,
        capabilities: 0x3fff,
        key: [0; 32],
        nonce: 17,
        identity: Identity {
            directory: 3,
            gameplay: 7,
            supplement: 12,
            gameplay_sha256: [0x11; 32],
            supplement_sha256: [0x66; 32],
        },
        name: Name::from("Al").unwrap(),
    }
}
fn info() -> ServerInfo {
    ServerInfo {
        name: ServerName::from("eu").unwrap(),
        map: Text::from("surf_a").unwrap(),
        identity: hello().identity,
        physics: Physics::SURF,
        mode: Mode::Surf,
        players: 2,
        capacity: 500,
        features: 0xff9f,
    }
}
fn checksum(packet: &mut [u8]) {
    let n = packet.len() - 4;
    let crc = crc32fast::hash(&packet[..n]);
    packet[n..].copy_from_slice(&crc.to_le_bytes());
}
fn emit(key: Key, value: Arc<[u8]>) -> Result<Packet> {
    let mut tx = Channel::default();
    tx.publish(key, Some(value))?;
    let mut frames = vec![];
    tx.emit(TOKEN, 7, false, |p| frames.push(p.clone()))
        .context("emit")?;
    assert_eq!(frames.len(), 1);
    Ok(frames.remove(0))
}
fn state() -> Result<Packet> {
    let mut v = View {
        tick: 42,
        world_epoch: 9,
        queued: 3,
        line_ack: 57,
        timer_tone: Some((41, TimerTone::PersonalBest)),
        ..Default::default()
    };
    v.widgets
        .set(SlotId::new(7).unwrap(), [-1, i32::MAX, i32::MIN]);
    let mut packet = Packet::new();
    Sender::default()
        .send(TOKEN, &v, &Default::default(), None, |p| packet = p.clone())
        .context("send")?;
    let got = Receiver::new(TOKEN)
        .accept(&support::world(0)?, &decode(&packet).unwrap())
        .context("state")?;
    assert_eq!(got.view, v);
    Ok(packet)
}
fn fragment() -> Result<Packet> {
    let map = support::world(240)?;
    let mut v = View {
        tick: 19,
        player: Player {
            ground: Some(0),
            position: Vec3::Z * carve_bsp::collision::EPSILON,
            ..Default::default()
        },
        ..Default::default()
    };
    let mut io = Default::default();
    map.step(&Physics::BHOP, &mut v.player, &mut io, UserCmd::default());
    let mut pieces = vec![];
    Sender::default()
        .send(TOKEN, &v, &io, None, |p| pieces.push(p.clone()))
        .context("fragments")?;
    assert!(pieces.len() >= 2);
    let mut rx = Receiver::new(TOKEN);
    let mut got = None;
    for p in &pieces {
        got = rx.accept(&map, &decode(p).unwrap());
    }
    assert_eq!(got.context("assembled")?, Authoritative { view: v, io });
    pieces.pop().context("last fragment")
}
fn packets() -> Result<Vec<Packet>> {
    let h = hello();
    let offer = Offer {
        version: 20,
        signature: None,
        key: [0x22; 32],
        challenge: [0x33; 32],
        nonce: h.nonce,
        info: info(),
    };
    let addr = "127.0.0.1:4212".parse()?;
    let gate = auth::Gate::new()?;
    let init = auth::Initiator::new(h)?;
    let mut cookie = gate.cookie(addr, init.hello, 100).context("cookie")?;
    let mut prove = init.answer(&decode(&cookie).unwrap()).context("prove")?;
    assert_eq!(
        gate.validate(addr, &decode(&prove).unwrap(), 100)
            .context("proof")?
            .hello,
        init.hello
    );
    cookie[21..53].fill(0);
    prove[21..85].fill(0);
    prove[87 + 27..87 + 59].fill(0);
    checksum(&mut prove[87..87 + 625]);
    checksum(&mut cookie);
    checksum(&mut prove);
    let join = encode::hello(TOKEN, h).unwrap();
    let catalog = encode::catalog(&decode(&join).unwrap()).unwrap();
    let input = Inputs {
        first: 17,
        acknowledged: Some(16),
        commands: [Input {
            view_epoch: 8,
            cmd: UserCmd {
                forward: 200.,
                yaw: 85.,
                ..Default::default()
            },
        }]
        .into_iter()
        .collect(),
        line: Some(Line {
            id: 1,
            text: "!r".try_into()?,
        }),
    };
    let mut scores = Scoreboard {
        tick: 19,
        total: 1,
        world_epoch: 9,
        ..Default::default()
    };
    scores.slots[0] = Some(Standing::from_hud(
        SessionId(13),
        h.name,
        Style::Scroll,
        Readout::default(),
        Some(25),
    ));
    let mut score = Packet::new();
    scores
        .send(TOKEN, |p| score = p.clone())
        .context("scores")?;
    let reliable = emit(Key::Navigate, Navigate::Channel(2).encode())?;
    let ack = Channel::default()
        .receive(&decode(&reliable).unwrap(), true)?
        .ack
        .context("ack")?;
    let mut out = ordered::Outbox::default();
    assert!(out.push_tone("go".try_into()?, chat::Span::default(), NoticeTone::Vote));
    let mut events = Packet::new();
    out.emit(TOKEN, 1, 8, |p| events = p.clone())
        .context("events")?;
    let events_ack = ordered::Inbox::default()
        .receive(&decode(&events).unwrap())
        .context("events ack")?;
    Ok(vec![
        encode::hello(0, h).unwrap(),
        encode::offer(TOKEN, offer).unwrap(),
        join,
        encode::reject(17, RejectReason::MapMismatch, "no").unwrap(),
        encode::inputs(TOKEN, &input).unwrap(),
        state()?,
        fragment()?,
        encode::peers(
            TOKEN,
            &Peers {
                tick: 7,
                world_epoch: 9,
                ..Default::default()
            },
        )
        .unwrap(),
        encode::bye(TOKEN).unwrap(),
        encode::query(17).unwrap(),
        encode::info(17, info()).unwrap(),
        score,
        encode::score_request(TOKEN, 2).unwrap(),
        cookie,
        prove,
        reliable,
        ack,
        Channel::recover(TOKEN).unwrap(),
        catalog,
        events,
        events_ack,
        DEST.enter(TOKEN).unwrap(),
        DEST.stay(TOKEN).unwrap(),
    ])
}
fn values(map: &Map) -> Result<Vec<(Key, Arc<[u8]>)>> {
    let course = ActiveCourse::new(
        1,
        Physics::SURF,
        Arc::new(CourseRules::compile(
            map,
            0,
            Pose::from_player(&Player::default()),
            false,
            vec![],
        )?),
    );
    let manifest = Manifest {
        content: ContentIdentity {
            map_sha256: [1; 32],
            supplement_sha256: [2; 32],
        },
        course: course.rules.digest(),
        rules: course.manifest.digest(),
        files: vec![],
    };
    let mut defs = Definitions::default();
    defs.set(hud::Definition {
        slot: SlotId::new(7).unwrap(),
        order: 1,
        accent: 2,
        caption: "Δ".try_into()?,
        hints: Hints {
            mode: ModeHint::Surf,
            anchor: Some(Anchor::Rail),
            bands: [[20, 30, 40]; 3],
        },
    });
    let transition = WorldTransition {
        destination: DEST,
        phase: world::Phase::Prepare,
        info: info(),
    };
    let ready = Prepared {
        destination: DEST,
        ready: true,
    };
    let mut session = auth::ServerKey::generate()?
        .issue(SessionId(13), 41, [0x45; 32], None, 100)?
        .to_vec();
    assert_eq!(session.len(), 121);
    session[57..].fill(0);
    let mut hub = HubSummary {
        landing: 1,
        total: 2,
        ..Default::default()
    };
    hub.worlds.push(world::DirectoryRow {
        channel_id: 1,
        epoch: 9,
        state: world::DirectoryState::Overtime,
        flags: world::flags::CHANNEL,
        players: 2,
        capacity: 500,
        tier: Some(3),
        label: "eu".try_into()?,
        map: Some(info().map),
    });
    let mut channels = chat::Channels::default();
    channels.lease("updates")?;
    let mut sheet = Sheet::new(
        Table {
            generation: 3,
            kind: Kind::Maps,
            page: 1,
            pages: 2,
            rows: [Row {
                label: "surf_a".try_into()?,
                detail: "T3".try_into()?,
            }]
            .into_iter()
            .collect(),
        },
        Selector::default(),
    );
    sheet.maps.push(info().map);
    let context = CourseContext {
        map: info().map,
        interval_ns: 15_000_000,
        max_velocity: 3500.,
        finish: Some(TimerTone::WorldRecord),
        ..Default::default()
    };
    Ok(vec![
        (Key::Manifest, manifest.encode()?),
        (Key::Course, course.encode()),
        (Key::Widgets, defs.encode().unwrap()),
        (Key::Transition, transition.encode().unwrap()),
        (Key::Prepared, ready.encode()),
        (Key::Navigate, Navigate::Watch(SessionId(14)).encode()),
        (Key::Session, session.into()),
        (Key::Hub, hub.encode().unwrap()),
        (Key::ChatMap, channels.encode().unwrap()),
        (Key::Subscribe, chat::subscription(0x33)),
        (Key::Sheet, sheet.encode().unwrap()),
        (Key::Ask, sheet.ask(Choice::Pick(0)).encode().unwrap()),
        (Key::Context, context.encode().unwrap()),
    ])
}

const PACKETS: [(PacketKind, &str); 23] = [
    (
        PacketKind::Hello,
        concat!(
            "435256000100000000000000001414ff3f00001100000000000000000000000000000000000000000000000000000000",
            "000000000000000000000003000000070000000c00000011111111111111111111111111111111111111111111111111",
            "11111111111111666666666666666666666666666666666666666666666666666666666666666602416c000000000000",
            "000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000",
            "000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000",
            "000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000",
            "000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000",
            "000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000",
            "000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000",
            "000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000",
            "000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000",
            "000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000",
            "000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000908411",
            "54",
        ),
    ),
    (
        PacketKind::Offer,
        concat!(
            "4352560002010203040506070814ff3f0000110000000000000002657506737572665f6103000000070000000c000000",
            "111111111111111111111111111111111111111111111111111111111111111166666666666666666666666666666666",
            "66666666666666666666666666666666000200f4019fff013a000200000001000001000000004844000016430000a040",
            "000080400000964200c05a450000824327ff964300009041000020410000a0409a99993f222222222222222222222222",
            "222222222222222222222222222222222222222233333333333333333333333333333333333333333333333333333333",
            "33333333ecad16f3",
        ),
    ),
    (
        PacketKind::Join,
        concat!(
            "435256140301020304050607081414ff3f00001100000000000000000000000000000000000000000000000000000000",
            "000000000000000000000003000000070000000c00000011111111111111111111111111111111111111111111111111",
            "11111111111111666666666666666666666666666666666666666666666666666666666666666602416c",
        ),
    ),
    (
        PacketKind::Reject,
        "4352560004110000000000000002026e6f0aff53fc",
    ),
    (
        PacketKind::Input,
        "435256140501020304050607081911000000100000000d080000000000aa420000484301000000022172",
    ),
    (
        PacketKind::State,
        concat!(
            "435256140601020304050607082a00000000000000008203390000000900000000000000000000000000e0ffffffffff",
            "ffff7f00000080032900000004000000000000000000",
        ),
    ),
    (
        PacketKind::Fragment,
        concat!(
            "4352561407010203040506070813000000bc2fd9f3ca0701000015000000650000001500000064000000150000006300",
            "0000150000006200000015000000610000001500000060000000150000005f000000150000005e000000150000005d00",
            "0000150000005c000000150000005b000000150000005a00000015000000590000001500000058000000150000005700",
            "000015000000560000001500000055000000150000005400000015000000530000001500000052000000150000005100",
            "00001500000050000000150000004f000000150000004e000000150000004d000000150000004c000000150000004b00",
            "0000150000004a0000001500000049000000150000004800000015000000470000001500000046000000150000004500",
            "000015000000440000001500000043000000150000004200000015000000410000001500000040000000150000003f00",
            "0000150000003e000000150000003d000000150000003c000000150000003b000000150000003a000000150000003900",
            "000015000000380000001500000037000000150000003600000015000000350000001500000034000000150000003300",
            "0000150000003200000015000000310000001500000030000000150000002f000000150000002e000000150000002d00",
            "0000150000002c000000150000002b000000150000002a00000015000000290000001500000028000000150000002700",
            "000015000000260000001500000025000000150000002400000015000000230000001500000022000000150000002100",
            "00001500000020000000150000001f000000150000001e000000150000001d000000150000001c000000150000001b00",
            "0000150000001a0000001500000019000000150000001800000015000000170000001500000016000000150000001500",
            "000015000000140000001500000013000000150000001200000015000000110000001500000010000000150000000f00",
            "0000150000000e000000150000000d000000150000000c000000150000000b000000150000000a000000150000000900",
            "000015000000080000001500000007000000150000000600000015000000050000001500000004000000150000000300",
            "000015000000020000001500000001000000150000000000000006000000f00000000100001500000001f00000000100",
            "0000",
        ),
    ),
    (
        PacketKind::Peers,
        "4352561408010203040506070807000000090000000000000000000000",
    ),
    (PacketKind::Bye, "43525614090102030405060708"),
    (
        PacketKind::Query,
        concat!(
            "435256000a11000000000000001414000000000000000000000000000000000000000000000000000000000000000000",
            "000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000",
            "000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000",
            "000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000",
            "000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000",
            "000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000",
            "000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000",
            "000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000",
            "000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000",
            "000000000000000000000000c5a08f82",
        ),
    ),
    (
        PacketKind::Info,
        concat!(
            "435256000b11000000000000001402657506737572665f6103000000070000000c000000111111111111111111111111",
            "111111111111111111111111111111111111111166666666666666666666666666666666666666666666666666666666",
            "66666666000200f4019fff013a000200000001000001000000004844000016430000a040000080400000964200c05a45",
            "0000824327ff964300009041000020410000a0409a99993ff455279c",
        ),
    ),
    (
        PacketKind::Scores,
        concat!(
            "435256140d0102030405060708130000000001000000000d00000002416c000000000100000000000019000900000000",
            "0100",
        ),
    ),
    (PacketKind::ScoreRequest, "435256140e010203040506070802"),
    (
        PacketKind::Cookie,
        concat!(
            "435256000f11000000000000001400000000000000000000000000000000000000000000000000000000000000000000",
            "00000000006164f6fa",
        ),
    ),
    (
        PacketKind::Prove,
        concat!(
            "435256001011000000000000001400000000000000000000000000000000000000000000000000000000000000000000",
            "000000000000000000000000000000000000000000000000000000000000000000000000007102435256000100000000",
            "000000001414ff3f00001100000000000000000000000000000000000000000000000000000000000000000000000000",
            "000003000000070000000c00000011111111111111111111111111111111111111111111111111111111111111116666",
            "66666666666666666666666666666666666666666666666666666666666602416c000000000000000000000000000000",
            "000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000",
            "000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000",
            "000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000",
            "000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000",
            "000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000",
            "000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000",
            "000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000",
            "000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000",
            "000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000",
            "0000000000000000000000000000000000000000000000000000000000000000000000009084115431104c49",
        ),
    ),
    (
        PacketKind::Reliable,
        "435256141101020304050607080701000000030000000007000000060200",
    ),
    (
        PacketKind::Ack,
        "4352561412010203040506070807010000000100000000000000000000000000000007000000",
    ),
    (PacketKind::Recover, "43525614130102030405060708"),
    (
        PacketKind::Catalog,
        concat!(
            "435256141401020304050607081414ff3f00001100000000000000000000000000000000000000000000000000000000",
            "000000000000000000000003000000070000000c00000011111111111111111111111111111111111111111111111111",
            "11111111111111666666666666666666666666666666666666666666666666666666666666666602416c",
        ),
    ),
    (
        PacketKind::Events,
        "4352561415010203040506070801000000010802676f00",
    ),
    (
        PacketKind::EventsAck,
        "43525614160102030405060708020000000000000000000000",
    ),
    (
        PacketKind::Enter,
        "435256141701020304050607081f00000009000000",
    ),
    (
        PacketKind::Stay,
        "435256141801020304050607081f00000009000000",
    ),
];

const KEYS: [(Key, &str); 13] = [
    (
        Key::Manifest,
        concat!(
            "435256141101020304050607080001000000820000000007000000010101010101010101010101010101010101010101",
            "01010101010101010101010102020202020202020202020202020202020202020202020202020202020202021a061a22",
            "842570aa8f3e3374aa2be8abc1fba5600dab0879abaddd4ed4a5ffb19752d6bbadaacd342f8d681998b087184d513d8a",
            "8fe07ddfbe3955fa803a848700",
        ),
    ),
    (
        Key::Course,
        concat!(
            "435256141101020304050607080101000000410000000007000000010000009752d6bbadaacd342f8d681998b087184d",
            "513d8a8fe07ddfbe3955fa803a84874352533100000000000000000000000000000000000000000000000000",
        ),
    ),
    (
        Key::Widgets,
        concat!(
            "4352561411010203040506070802010000001a000000000700000008ffffffffffffff07010202ce940b0201141e2814",
            "1e28141e28",
        ),
    ),
    (
        Key::Transition,
        concat!(
            "435256141101020304050607080501000000a300000000070000001f000000090000000002657506737572665f610300",
            "0000070000000c0000001111111111111111111111111111111111111111111111111111111111111111666666666666",
            "6666666666666666666666666666666666666666666666666666000200f4019fff013a00020000000100000100000000",
            "4844000016430000a040000080400000964200c05a450000824327ff964300009041000020410000a0409a99993f",
        ),
    ),
    (
        Key::Prepared,
        "4352561411010203040506070806010000000900000000070000001f0000000900000001",
    ),
    (
        Key::Navigate,
        "435256141101020304050607080701000000050000000007000000010e000000",
    ),
    (
        Key::Session,
        concat!(
            "43525614110102030405060708080100000079000000000700000043525232180100000000000029000000000000000d",
            "000000454545454545454545454545454545454545454545454545454545454545454500000000000000000000000000",
            "000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000",
            "00000000",
        ),
    ),
    (
        Key::Hub,
        concat!(
            "435256141101020304050607080901000000220000000007000000010100020000000118000100090000000301000200",
            "f4010302657506737572665f61",
        ),
    ),
    (
        Key::ChatMap,
        "435256141101020304050607080a01000000090000000007000000010775706461746573",
    ),
    (
        Key::Subscribe,
        "435256141101020304050607080b010000000800000000070000003300000000000000",
    ),
    (
        Key::Sheet,
        concat!(
            "435256141101020304050607080d010000002700000000070000000100000000000000000106737572665f6100040300",
            "000002010002000106737572665f61025433",
        ),
    ),
    (
        Key::Ask,
        "435256141101020304050607080e01000000060000000007000000030000000100",
    ),
    (
        Key::Context,
        concat!(
            "435256141101020304050607080f01000000240000000007000000010600737572665f61030200000004010000050400",
            "c0e1e40006040000c05a4510010005",
        ),
    ),
];

fn unhex(data: &str) -> Vec<u8> {
    let (pairs, tail) = data.as_bytes().as_chunks::<2>();
    assert!(tail.is_empty());
    pairs
        .iter()
        .map(|b| u8::from_str_radix(std::str::from_utf8(b).unwrap(), 16).unwrap())
        .collect()
}
#[test]
fn all_23_packet_envelopes() -> Result<()> {
    let actual = packets()?;
    assert_eq!(actual.len(), PACKETS.len());
    assert_eq!(PacketKind::ALL, PACKETS.map(|p| p.0));
    for ((kind, hex), packet) in PACKETS.into_iter().zip(actual) {
        let expected = unhex(hex);
        assert_eq!(packet.as_slice(), expected, "{kind:?}");
        let got = decode(&expected).context("invalid frozen packet")?;
        assert_eq!(got.kind, kind);
        assert_eq!(expected[4], kind as u8);
        for n in 0..13 {
            assert!(decode(&expected[..n]).is_none());
        }
    }
    assert_eq!(PacketKind::parse(12), None);
    for tag in [0, 12, 25, 127, 255] {
        let mut bytes = encode::bye(TOKEN).unwrap();
        bytes[4] = tag;
        assert!(decode(&bytes).is_none());
    }
    Ok(())
}
#[test]
fn all_13_reliable_envelopes_and_directions() -> Result<()> {
    let map = support::world(0)?;
    let actual = values(&map)?;
    assert_eq!(actual.len(), KEYS.len());
    assert_eq!(Key::ALL, KEYS.map(|p| p.0));
    for (i, ((key, hex), (k, value))) in KEYS.into_iter().zip(actual).enumerate() {
        assert_eq!(k, key);
        assert_eq!(k.index(), i);
        let wire = unhex(hex);
        assert_eq!(emit(k, value.clone())?.as_slice(), wire, "{key:?}");
        assert_eq!(wire[13], key.tag());
        assert_eq!(Key::read(wire[13]), Some(k));
        let p = decode(&wire).context("reliable envelope")?;
        let mut channel = Channel::default();
        let server = matches!(
            key,
            Key::Prepared | Key::Navigate | Key::Subscribe | Key::Ask
        );
        assert!(channel.receive(&p, !server).is_err());
        let reply = channel.receive(&p, server)?;
        let update = reply.update.context("reliable update")?;
        assert_eq!((update.generation, update.key), (1, key));
        let decoded = update.value.context("value")?;
        assert_eq!(decoded, value.as_ref());
        assert!(channel.receive(&p, server)?.update.is_none());
        let payload = decoded.as_slice();
        assert!(
            match key {
                Key::Manifest => Manifest::decode(payload).is_some(),
                Key::Course => ActiveCourse::decode(&map, Physics::SURF, payload).is_some(),
                Key::Widgets => Definitions::decode(payload).is_some(),
                Key::Transition =>
                    WorldTransition::decode(payload).is_some_and(|v| v.info == info()),
                Key::Prepared => Prepared::decode(payload).is_some(),
                Key::Navigate => Navigate::decode(payload).is_some(),
                Key::Session => payload.len() == 121,
                Key::Hub => HubSummary::decode(payload).is_some(),
                Key::ChatMap => chat::Channels::decode(payload).is_some(),
                Key::Subscribe => chat::read_subscription(payload) == Some(0x33),
                Key::Sheet => Sheet::decode(payload).is_some(),
                Key::Ask => Ask::decode(payload).is_some(),
                Key::Context => CourseContext::decode(payload).is_some(),
            },
            "{key:?}"
        );
    }
    Ok(())
}

#[test]
fn unassigned_keys_ack_only_the_fragment_received_without_assembly() -> Result<()> {
    let mut tx = Channel::default();
    tx.publish(Key::Course, Some(vec![8; 3073].into()))?;
    let mut frames = vec![];
    tx.emit(TOKEN, 22, false, |p| frames.push(p.clone()))
        .context("fragments")?;
    assert_eq!(frames.len(), 4);
    let mut rx = Channel::default();
    for tag in [3, 4, 12, 16, 17, 18, 19, 20, 255] {
        assert_eq!(Key::read(tag), None);
        for i in [3, 0, 2, 1, 1] {
            let mut raw = frames[i].clone();
            raw[13] = tag;
            let p = decode(&raw).context("future packet")?;
            for server in [true, false] {
                let got = rx.receive(&p, server)?;
                assert!(got.update.is_none());
                let ack = got.ack.context("selective ACK")?;
                assert_eq!(ack[13], tag);
                assert_eq!(u128::from_le_bytes(ack[18..34].try_into()?), 1 << i);
            }
        }
    }
    // A real generation in the original slot still needs all four pieces.
    for (i, raw) in frames.iter().enumerate() {
        let got = rx.receive(&decode(raw).unwrap(), false)?;
        assert_eq!(got.update.is_some(), i == 3);
    }
    Ok(())
}

#[test]
fn reserved_tags_and_state_bits_cannot_alias_live_actions() -> Result<()> {
    assert_eq!(TimerTone::decode(8), None);
    assert_eq!(NoticeTone::decode(7), None);
    assert_eq!(chat::Channels::default().name(3), None);
    assert_eq!(chat::mandatory(u64::MAX) & chat::bit(3), 0);
    assert_eq!(
        [
            chat::SYSTEM,
            chat::WORLD,
            chat::HUB,
            chat::DIRECT,
            chat::STAFF,
            chat::RECORDS,
            chat::EVENTS
        ],
        [0, 1, 2, 4, 5, 6, 7]
    );
    let mut out = ordered::Outbox::default();
    assert!(!out.push("A  ›  x".try_into()?, chat::Span::new(3, SessionId(1), 1)));
    let mut events = unhex(
        PACKETS
            .iter()
            .find(|p| p.0 == PacketKind::Events)
            .unwrap()
            .1,
    );
    events[18] = 7;
    assert!(
        ordered::Inbox::default()
            .receive(&decode(&events).unwrap())
            .is_none()
    );
    for tag in [0, 3, 4, 5] {
        for n in [3, 5, 9, 82] {
            let mut raw = vec![1; n];
            raw[0] = tag;
            assert_eq!(Navigate::decode(&raw), None);
        }
    }
    let raw = unhex(KEYS.iter().find(|p| p.0 == Key::Sheet).unwrap().1);
    let mut table = raw[27..].to_vec();
    assert_eq!(table[23], Kind::Maps as u8);
    for tag in [3, 4, 6, 7, 8, 255] {
        assert_eq!(Kind::read(tag), None);
        table[23] = tag;
        assert!(Sheet::decode(&table).is_none());
    }
    assert!(Ask::decode(&[1, 0, 0, 0, 3, 0]).is_none());
    let map = support::world(0)?;
    for (offset, bit) in [(22, 4), (23, 128)] {
        let mut raw = state()?;
        raw[offset] |= bit;
        assert!(
            Receiver::new(TOKEN)
                .accept(&map, &decode(&raw).unwrap())
                .is_none()
        );
    }
    Ok(())
}

#[test]
fn discovery_rejects_v18_preserves_future_bits_and_never_amplifies() -> Result<()> {
    assert_eq!((VERSION, CAPS, CRV20), (20, 0x3fff, 1 << 13));
    let mut h = encode::hello(0, hello()).unwrap();
    h[13..15].copy_from_slice(&[18, 18]);
    h[15..19].copy_from_slice(&0xfffu32.to_le_bytes());
    checksum(&mut h);
    let response = upgrade_reply(&h).context("upgrade response")?;
    assert_eq!(&response[..4], b"CRV\0");
    assert!(response.len() <= h.len());
    assert_eq!(
        decode(&response)
            .unwrap()
            .rejection()
            .unwrap()
            .text
            .as_str(),
        "Upgrade Carve • this server requires CRV20 + CRS2"
    );
    let mut full = info();
    full.name = ServerName::from("a".repeat(80).as_str()).unwrap();
    full.map = Text::from("x".repeat(TEXT).as_str()).unwrap();
    let query = encode::query(TOKEN).unwrap();
    assert_eq!(decode(&query).unwrap().payload.len(), 431);
    for high in 0u16..=127 {
        full.features = (high << 9) | 0x19f;
        let reply = encode::info(TOKEN, full).unwrap();
        assert!(reply.len() <= query.len());
        let p = decode(&reply).unwrap();
        assert_eq!(p.info(), Some(full));
        assert_eq!(
            &p.payload[p.payload.len() - 63..p.payload.len() - 61],
            &full.features.to_le_bytes()
        );
    }
    for bit in [5, 6] {
        let mut bytes = encode::info(TOKEN, full).unwrap();
        let mask = bytes.len() - 67;
        bytes[mask] |= 1 << bit;
        checksum(&mut bytes);
        assert!(decode(&bytes).unwrap().info().is_none());
        assert!(
            encode::info(
                TOKEN,
                ServerInfo {
                    features: 1 << bit,
                    ..full
                }
            )
            .is_none()
        );
    }
    Ok(())
}

#[test]
fn one_hundred_thousand_mutated_and_arbitrary_inputs_do_not_panic() -> Result<()> {
    use std::hint::black_box;
    let map = support::world(0)?;
    let seeds: Vec<_> = PACKETS
        .iter()
        .map(|(_, s)| unhex(s))
        .chain(KEYS.iter().map(|(_, s)| unhex(s)))
        .collect();
    let mut rng = 0x9e37_79b9u32;
    let mut random = || {
        rng ^= rng << 13;
        rng ^= rng >> 17;
        rng ^= rng << 5;
        rng as usize
    };
    let mut buffer = [0; MAX_PACKET + 1];
    let mut rx = Receiver::new(TOKEN);
    let mut lane = Channel::default();
    let mut events = ordered::Inbox::default();
    for i in 0..100_000 {
        let n = if i % 3 == 0 {
            let n = random() % buffer.len();
            for byte in &mut buffer[..n] {
                *byte = random() as u8;
            }
            n
        } else {
            let seed = &seeds[random() % seeds.len()];
            let n = if i % 3 == 1 {
                random() % (seed.len() + 1)
            } else {
                seed.len()
            };
            buffer[..n].copy_from_slice(&seed[..n]);
            for _ in 0..(1 + random() % 5) {
                if n > 0 {
                    buffer[random() % n] ^= 1 << (random() % 8);
                }
            }
            if n > 17 && &buffer[..4] == b"CRV\0" {
                checksum(&mut buffer[..n]);
            }
            n
        };
        let raw = &buffer[..n];
        let _ = black_box(upgrade_reply(raw));
        // Also reach the inner grammars when the envelope itself was damaged.
        let p = decode(raw).unwrap_or_else(|| PacketRef {
            kind: PacketKind::ALL[i % 23],
            token: TOKEN,
            payload: raw,
        });
        let _ = black_box((
            p.hello(),
            p.offer(),
            p.info(),
            p.inputs(),
            p.peers(),
            p.rejection(),
            p.is_query(),
            Destination::read_packet(&p),
        ));
        let _ = black_box(rx.accept(&map, &p));
        let _ = black_box(lane.receive(&p, i % 2 == 0));
        let _ = black_box(events.receive(&p));
        let body = if p.kind == PacketKind::Reliable {
            p.payload.get(14..).unwrap_or_default()
        } else {
            p.payload
        };
        let _ = black_box((
            Definitions::decode(body),
            WorldTransition::decode(body),
            HubSummary::decode(body),
            Navigate::decode(body),
            Prepared::decode(body),
        ));
        let _ = black_box((
            Manifest::decode(body),
            ActiveCourse::decode(&map, Physics::SURF, body),
            CourseContext::decode(body),
            chat::Channels::decode(body),
            Sheet::decode(body),
            Ask::decode(body),
        ));
    }
    Ok(())
}

#[test]
fn eight_maximum_definitions_and_all_24_signed_lanes_fit_sealed_packets() -> Result<()> {
    let mut defs = Definitions::default();
    let mut view = View {
        tick: 1,
        ..Default::default()
    };
    for i in 0..8 {
        let slot = SlotId::new(i).unwrap();
        defs.set(hud::Definition {
            slot,
            order: 255,
            accent: 3,
            caption: "abcdefghijklmnopqrst".try_into()?,
            hints: Hints {
                mode: ModeHint::Bhop,
                anchor: Some(Anchor::Card),
                bands: [[1, 23, 100]; 3],
            },
        });
        view.widgets
            .set(slot, [i32::MIN + i32::from(i), -1, i32::MAX]);
    }
    let bytes = defs.encode().unwrap();
    assert_eq!(bytes.len(), 289);
    assert_eq!(Definitions::decode(&bytes), Some(defs));
    for n in 0..bytes.len() {
        assert!(Definitions::decode(&bytes[..n]).is_none());
    }
    for i in 0..8 {
        let offset = 1 + i * 36 + 24;
        assert_eq!(bytes[offset], 11);
        for size in [0, 10, 12, 255] {
            let mut wrong = bytes.to_vec();
            wrong[offset] = size;
            assert!(Definitions::decode(&wrong).is_none());
        }
    }
    let defs_size = emit(Key::Widgets, bytes)?.len() + auth::OVERHEAD;
    let mut frames = vec![];
    Sender::default()
        .send(TOKEN, &view, &Default::default(), None, |p| {
            frames.push(p.clone())
        })
        .context("full state")?;
    assert_eq!(frames.len(), 1);
    let state_size = frames[0].len() + auth::OVERHEAD;
    assert!(defs_size <= MAX_PACKET && state_size <= MAX_PACKET);
    let got = Receiver::new(TOKEN)
        .accept(&support::world(0)?, &decode(&frames[0]).unwrap())
        .unwrap();
    assert_eq!(got.view, view);
    println!(
        "CRV20 eight definitions={defs_size} bytes, 24 signed lanes State={state_size} bytes including AEAD"
    );
    Ok(())
}
