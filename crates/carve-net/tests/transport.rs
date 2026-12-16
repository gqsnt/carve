use anyhow::{Context, Result};
use carve_bsp::{
    Entities,
    collision::{CollisionBuilder, EPSILON, Level, SOLID, TRIGGER},
};
use carve_net::*;
use carve_sim::{
    Bounds, Physics, Player, TickRate, UserCmd, Vec3, buttons,
    game::{Map, Phase},
};
use std::{net::UdpSocket, time::Duration};

fn world(outputs: usize) -> Result<Map> {
    let mut b = CollisionBuilder::default();
    b.cuboid(
        Bounds::new(Vec3::splat(-20000.), Vec3::new(20000., 20000., 0.)),
        SOLID,
        0,
    )?;
    b.cuboid(
        Bounds::new(Vec3::new(-100., -100., 0.), Vec3::new(100., 100., 18.)),
        TRIGGER,
        1,
    )?;
    let actions =
        r#""OnStartTouch" "!activator,AddOutput,targetname fast,0.20,-1" "#.repeat(outputs);
    let source = format!(
        r#"{{"classname" "worldspawn"}}
        {{"classname" "trigger_multiple" "spawnflags" "1" {actions}
          "OnStartTouch" "!activator,AddOutput,gravity 0.8,0.05,1"
          "OnEndTouch" "!activator,AddOutput,gravity 1,0.04,-1"}}"#
    );
    Map::compile(Level {
        collision: b.finish(),
        entities: Entities::parse(source.into_bytes())?,
        models: vec![],
    })
}

fn initial() -> Authoritative {
    let mut s = Authoritative::default();
    s.view.player = Player {
        position: Vec3::Z * EPSILON,
        ground: Some(0),
        ..Player::default()
    };
    s.view.view_epoch = 1;
    s.view.hud.phase = Phase::Ready;
    s
}
fn cmd(t: u32) -> UserCmd {
    let left = t % 21 < 11;
    UserCmd {
        pitch: (t % 91) as f32 - 45.,
        yaw: (t.wrapping_mul(3) % 360) as f32 - 180.,
        forward: 400.,
        side: if left { 400. } else { -400. },
        up: 0.,
        buttons: buttons::JUMP
            | buttons::FORWARD
            | if left { buttons::RIGHT } else { buttons::LEFT }
            | if t % 88 < 15 { buttons::DUCK } else { 0 },
    }
}
const TOKEN: u64 = 13579;
fn line(id: u32, text: &str) -> Line {
    Line {
        id,
        text: Text::from(text).unwrap(),
    }
}

#[test]
fn round_trip_control_inputs_and_peers() -> Result<()> {
    let identity = Identity {
        directory: 42,
        gameplay: 99,
        supplement: 987,
    };
    let h = Hello {
        nonce: 123,
        identity,
        name: Name::from("mø").unwrap(),
    };
    for token in [0, TOKEN] {
        let p = encode::hello(token, h).unwrap();
        assert_eq!(decode(&p).and_then(|v| v.hello()), Some(h));
    }
    for rate in TickRate::ALL {
        let o = Offer {
            signature: None,
            key: [2; 32],
            challenge: [3; 32],
            nonce: h.nonce,
            info: ServerInfo {
                name: ServerName::from(&"x".repeat(80)).unwrap(),
                map: Text::from(&"a".repeat(192)).unwrap(),
                identity,
                mode: carve_sim::Mode::Surf,
                players: 31,
                capacity: 32,
                practice: true,
                zones: false,
                replays: true,
                mapvote: false,
                ssj: false,
                strafetrainer: false,
                fastdl: false,
                physics: Physics {
                    rate,
                    jump_align: true,
                    ..Physics::SURF
                },
            },
        };
        let p = encode::offer(TOKEN, o).unwrap();
        assert_eq!(decode(&p).and_then(|v| v.offer()), Some(o));
        assert!(p.len() <= encode::hello(0, h).unwrap().len());
        let q = encode::query(TOKEN).unwrap();
        assert!(decode(&q).unwrap().is_query());
        for v in [encode::info(TOKEN, o.info), encode::level(TOKEN, o.info)] {
            let v = v.unwrap();
            let protected = decode(&v).unwrap().kind == PacketKind::Level;
            if !protected {
                assert!(v.len() <= q.len() && q.len() <= 352);
            }
            assert_eq!(
                decode(&v).unwrap().info(),
                Some(if protected {
                    o.info
                } else {
                    o.info.advertised()
                })
            );
            for len in 0..v.len() {
                assert!(decode(&v[..len]).is_none());
            }
        }
        for bad in [
            "..",
            "./escaped",
            "..\\escape",
            "C:map",
            "x\n",
            " x ",
            ".",
            "",
        ] {
            let mut i = o.info;
            i.map = Text::from(bad).unwrap();
            assert!(encode::info(TOKEN, i).is_none());
        }
    }
    let mut x = Inputs {
        acknowledged: Some(5),
        first: u32::MAX - 1,
        line: Some(line(3, "!r")),
        ..Inputs::default()
    };
    for t in 0..4 {
        x.commands.push(Input {
            view_epoch: t,
            cmd: cmd(t),
        });
    }
    let packet = encode::inputs(TOKEN, &x).unwrap();
    assert_eq!(decode(&packet).and_then(|v| v.inputs()), Some(x.clone()));
    for i in 0..packet.len() {
        assert!(decode(&packet[..i]).is_none());
        let mut damaged = packet.clone();
        damaged[i] ^= 7;
        assert!(decode(&damaged).is_none());
    }
    x.commands[3].cmd.forward = f32::NAN;
    assert!(
        decode(&encode::inputs(TOKEN, &x).unwrap())
            .and_then(|p| p.inputs())
            .is_none()
    );
    let mut p = Peers {
        tick: 42,
        ..Default::default()
    };
    for (i, s) in p.poses.iter_mut().enumerate() {
        *s = Some(Avatar {
            cut: i as u8,
            yaw: 90.,
            pitch: -10.,
            position: Vec3::splat(i as f32 * 32.),
            ducked: i % 2 == 0,
        });
    }
    let mut poses = PeerView::default();
    let packet = encode::peers(TOKEN, &p).unwrap();
    let observed = decode(&packet).and_then(|v| v.peers()).context("pose")?;
    assert_eq!(observed, p);
    assert!(poses.receive(observed));
    assert!(!poses.receive(p.clone()));
    p.tick += 1;
    p.poses[0].as_mut().unwrap().position += Vec3::X * 20.;
    p.poses[1].as_mut().unwrap().cut = 99;
    p.poses[1].as_mut().unwrap().position += Vec3::X * 20.;
    assert!(poses.receive(p));
    assert_eq!(poses.sample(0.5)[0].unwrap().position.x, 10.);
    assert_eq!(poses.sample(0.5)[1].unwrap().position.x, 52.);
    Ok(())
}

#[test]
fn trigger_storm_reassembles_only_complete_state_even_across_wrap() -> Result<()> {
    let m = world(240)?;
    let mut s = initial();
    s.view.tick = u32::MAX;
    s.view.timer_tone = Some((u32::MAX, carve_sim::game::TimerTone::Start));
    s.view.notice = Some(line(37, "Ready"));
    s.view.hud.pr_ns = Some(377_555_812_321);
    s.view.hud.wr_ns = Some(297_555_002_321);
    s.view.hud.elapsed_ns = 35_400_000_000;
    s.view.hud.sync = 9984;
    s.view.player.water_jump_velocity = Vec3::new(0.1, 453., 123.);
    s.view.player.ladder_normal = Vec3::Y;
    let cfg = Physics::BHOP;
    m.step(&cfg, &mut s.view.player, &mut s.io, cmd(0));
    assert!(s.io.pending() >= 240);
    let mut send = Sender::default();
    let mut receive = Receiver::new(TOKEN);
    let mut packets = vec![];
    let result = send
        .send(TOKEN, &s.view, &s.io, None, |p| packets.push(p.to_vec()))
        .unwrap();
    assert!(result.packets >= 2 && !result.delta);
    assert_eq!(receive.last(), None);
    for p in packets.iter().skip(1).rev() {
        for _ in 0..2 {
            assert!(receive.accept(&m, &decode(p).unwrap()).is_none());
        }
    }
    assert_eq!(receive.last(), None);
    assert_eq!(
        receive.accept(&m, &decode(&packets[0]).unwrap()),
        Some(s.clone())
    );
    for n in 0..5 {
        s.view.tick = n;
        if n == 2 {
            s.view.timer_tone = Some((2, carve_sim::game::TimerTone::PersonalBest));
        }
        s.view.player.position.z += 1.;
        packets.clear();
        let delta = send
            .send(TOKEN, &s.view, &s.io, receive.last(), |p| {
                packets.push(p.to_vec())
            })
            .unwrap()
            .delta;
        assert_eq!(delta, n > 0);
        if n == 2 {
            continue;
        }
        let actual = packets
            .iter()
            .rev()
            .find_map(|p| receive.accept(&m, &decode(p)?));
        assert_eq!(actual, Some(s.clone()));
    }
    Ok(())
}

#[test]
fn one_step_per_tick_across_wrap_despite_duplicates_and_future_data() {
    let mut inbox = Inbox::at(u32::MAX - 1);
    let mut batch = Inputs {
        first: u32::MAX,
        line: Some(line(1, "!tele")),
        ..Default::default()
    };
    for t in 0..4 {
        batch.commands.push(Input {
            view_epoch: t,
            cmd: cmd(t),
        });
    }
    inbox.push(&batch);
    batch.commands[0].cmd.yaw = 25.;
    for _ in 0..32 {
        inbox.push(&batch);
    }
    assert_eq!(inbox.queued(), 4);
    for t in 0..4 {
        let v = inbox.advance().unwrap();
        assert_eq!(v.tick, u32::MAX.wrapping_add(t));
        assert_eq!(v.input.cmd, cmd(t));
        assert_eq!(v.line.is_some(), t == 0);
        assert!(!v.missing);
    }
    batch.first = 998;
    inbox.push(&batch);
    assert_eq!(inbox.queued(), 0);
    for n in 0..5 {
        let v = inbox.advance().unwrap();
        assert!(v.missing && v.line.is_none());
        assert_eq!(v.input.cmd.forward == 0., n >= 3);
    }
}

/// Transfer each packet through real loopback sockets. The simulated part
/// is the receive queue and its delivery clock, so the case is repeatable.
struct Link {
    tx: UdpSocket,
    rx: UdpSocket,
    queue: Vec<(u32, Packet)>,
    seed: u32,
    sent: usize,
    lost: usize,
    duplicated: usize,
}
impl Link {
    fn new(seed: u32) -> Result<Self> {
        let tx = UdpSocket::bind("127.0.0.1:0")?;
        let rx = UdpSocket::bind("127.0.0.1:0")?;
        tx.connect(rx.local_addr()?)?;
        rx.connect(tx.local_addr()?)?;
        rx.set_read_timeout(Some(Duration::from_secs(2)))?;
        Ok(Self {
            tx,
            rx,
            queue: vec![],
            seed,
            sent: 0,
            lost: 0,
            duplicated: 0,
        })
    }
    fn send(&mut self, now: u32, data: &[u8], blackout: bool) {
        assert_eq!(self.tx.send(data).unwrap(), data.len());
        let mut bytes = [0; MAX_PACKET + 1];
        let n = self.rx.recv(&mut bytes).unwrap();
        assert_eq!(&bytes[..n], data);
        self.sent += 1;
        let mut p = Packet::new();
        p.try_extend_from_slice(&bytes[..n]).unwrap();
        self.seed = self.seed.wrapping_mul(1664525).wrapping_add(1013904223);
        if now >= 1100 {
            self.queue.push((now, p));
        } else if blackout || (self.seed >> 16) % 100 < 9 {
            self.lost += 1;
        } else {
            let time = now + 1 + (self.seed >> 8) % 6;
            if self.seed % 37 < 2 {
                self.duplicated += 1;
                self.queue.push((time + 3, p.clone()));
            }
            self.queue.push((time, p));
        }
    }
    fn deliver(&mut self, now: u32, mut on: impl FnMut(PacketRef<'_>)) {
        self.queue.retain(|(due, p)| {
            if *due > now {
                return true;
            }
            on(decode(p).unwrap());
            false
        });
    }
}
fn apply(m: &Map, cfg: &Physics, auth: &mut Authoritative, inbox: &Inbox, i: TickInput) {
    if let Some(line) = i.line {
        assert_eq!(line.text.as_str(), "!r");
        auth.view.player = initial().view.player;
        auth.io = Default::default();
        auth.view.notice = Some(line);
        auth.view.view_epoch += 1;
    }
    let v = &mut auth.view;
    let cmd = i.input.applied(v.view_epoch, &v.player);
    let step = m.step(cfg, &mut v.player, &mut auth.io, cmd);
    v.view_epoch += u32::from(step.reset_view);
    assert!(!step.overflow);
    v.tick = i.tick;
    v.hud.elapsed_ns += cfg.rate.interval().as_nanos() as u64;
    v.queued = inbox.queued();
    v.line_ack = inbox.line_ack();
}

#[test]
fn actual_udp_loss_jitter_bursts_prediction_and_exact_recovery() -> Result<()> {
    let m = world(2)?;
    for rate in TickRate::ALL {
        let cfg = Physics {
            rate,
            ..Physics::BHOP
        };
        let mut auth = initial();
        let mut client = Client::new(cfg, &auth);
        let mut server = Inbox::default();
        let mut sender = Sender::default();
        let mut receiver = Receiver::new(TOKEN);
        let mut up = Link::new(0x65325)?;
        let mut down = Link::new(0x9993)?;
        let (mut deltas, mut bytes, mut keys, mut gaps, mut rollbacks, mut matched, mut actions) =
            (0, 0, 0, 0, 0, 0, 0);
        const N: u32 = 1400;
        for t in 0..N + 20 {
            if t == 222 || t == 640 {
                assert!(client.queue("!r"));
            }
            if t < N {
                let packet = encode::inputs(TOKEN, &client.predict(&m, cmd(t))).unwrap();
                up.send(t, &packet, (219..233).contains(&t));
            }
            up.deliver(t, |p| server.push(&p.inputs().unwrap()));
            if server.tick() == N {
                break;
            }
            if let Some(i) = server.advance() {
                gaps += u32::from(i.missing);
                actions += u32::from(i.line.is_some());
                apply(&m, &cfg, &mut auth, &server, i);
                let tx = sender
                    .send(TOKEN, &auth.view, &auth.io, server.acknowledged(), |p| {
                        down.send(t, p, (615..695).contains(&t))
                    })
                    .unwrap();
                if tx.delta {
                    deltas += 1;
                    bytes += tx.bytes;
                } else {
                    keys += 1;
                }
            }
            down.deliver(t, |p| {
                if let Some(state) = receiver.accept(&m, &p) {
                    let adjust = client.reconcile(&m, &state).unwrap();
                    if adjust.matched {
                        matched += 1;
                    } else {
                        rollbacks += 1;
                    }
                }
            });
        }
        println!(
            "{rate:?} inputs={}/{} snapshots={}/{} dropped, duplicates={} gaps={gaps} deltas={deltas} mean_delta={:.1} B keys={keys} exact={matched} corrections={rollbacks} final={}",
            up.lost,
            up.sent,
            down.lost,
            down.sent,
            up.duplicated + down.duplicated,
            bytes as f64 / f64::from(deltas),
            client.current.tick
        );
        assert!(
            up.lost * 20 > up.sent
                && down.lost * 20 > down.sent
                && up.duplicated > 0
                && down.duplicated > 0
        );
        assert!(gaps > 0 && keys > 40 && deltas > 1000 && rollbacks > 0 && matched > 500);
        assert_eq!(actions, 2);
        assert_eq!(client.unacknowledged() + client.waiting_lines(), 0);
        assert_eq!(client.current.tick, N);
        assert_eq!(client.current.player, auth.view.player);
        assert_eq!(client.current.io, auth.io);
        assert_eq!(client.authority, auth.view);
    }
    Ok(())
}

#[test]
fn no_heap_traffic_for_steady_batched_commands_corrections_and_snapshots() -> Result<()> {
    let m = world(3)?;
    let cfg = Physics::BHOP;
    let mut auth = initial();
    let mut client = Client::new(cfg, &auth);
    let mut server = Inbox::default();
    let mut sender = Sender::default();
    let mut receiver = Receiver::new(TOKEN);
    let usage = allocation_counter::measure(|| {
        for tick in 0..512 {
            let batch = client.predict(&m, cmd(tick));
            let out = encode::inputs(TOKEN, &batch).unwrap();
            server.push(&decode(&out).and_then(|p| p.inputs()).unwrap());
            if let Some(i) = server.advance() {
                apply(&m, &cfg, &mut auth, &server, i);
                if tick % 91 == 44 {
                    auth.view.player.velocity.x += 200.;
                }
                sender
                    .send(TOKEN, &auth.view, &auth.io, server.acknowledged(), |p| {
                        let s = receiver.accept(&m, &decode(p).unwrap()).unwrap();
                        client.reconcile(&m, &s).unwrap();
                    })
                    .unwrap();
            }
        }
    });
    assert_eq!(usage.count_total, 0);
    Ok(())
}

#[test]
fn packet_readers_tolerate_truncated_and_damaged_payloads_with_valid_envelopes() -> Result<()> {
    let m = world(4)?;
    let mut auth = initial();
    auth.view.notice = Some(line(3, "practice"));
    let mut sender = Sender::default();
    let mut packet = Vec::new();
    sender
        .send(TOKEN, &auth.view, &auth.io, None, |p| packet = p.to_vec())
        .unwrap();
    let body = decode(&packet).unwrap().payload;
    let mut receiver = Receiver::new(TOKEN);
    for kind in [
        PacketKind::Hello,
        PacketKind::Join,
        PacketKind::Offer,
        PacketKind::Query,
        PacketKind::Info,
        PacketKind::Level,
        PacketKind::Input,
        PacketKind::Reject,
        PacketKind::State,
        PacketKind::Fragment,
        PacketKind::Peers,
    ] {
        let mut random = 7u32;
        for i in 0..2048 {
            let mut data = [0u8; MAX_PACKET];
            let length = if i < body.len() {
                i
            } else {
                random as usize % MAX_PACKET
            };
            for b in &mut data[..length] {
                random = random.wrapping_mul(1664525).wrapping_add(1013904223);
                *b = (random >> 20) as u8;
            }
            if i < body.len() {
                data[..length].copy_from_slice(&body[..length]);
            }
            let p = PacketRef {
                token: TOKEN,
                kind,
                payload: &data[..length],
            };
            let _ = (
                p.hello(),
                p.offer(),
                p.is_query(),
                p.info(),
                p.inputs(),
                p.rejection(),
                p.peers(),
                receiver.accept(&m, &p),
            );
        }
    }
    assert!(receiver.last().is_none());
    Ok(())
}

#[test]
fn roster_packets_match_individual_encoding_for_every_receiver() {
    for active in [0_u32, 1, 0x80000000, 0x79a24327, u32::MAX] {
        let p = Peers {
            held: 0,
            tick: 77,
            world_epoch: 54,
            occupants: std::array::from_fn(|i| {
                SessionId(if active & (1 << i) != 0 {
                    4000 + i as u32
                } else {
                    0
                })
            }),
            poses: std::array::from_fn(|i| {
                (active & (1 << i) != 0).then_some(Avatar {
                    position: Vec3::splat(i as f32 * -4.25),
                    pitch: i as f32 - 24.,
                    yaw: i as f32 * 2.8125,
                    ducked: i & 1 == 0,
                    cut: i as u8,
                })
            }),
        };
        let list = encode::Roster::new(&p).unwrap();
        assert!(list.packet(TOKEN, Some(usize::MAX)).is_none());
        for i in 0..p.poses.len() {
            let mut solo = p.clone();
            solo.poses[i] = None;
            solo.occupants[i] = SessionId(0);
            let tx = list.packet(TOKEN, Some(i)).unwrap();
            assert_eq!(tx, encode::peers(TOKEN, &solo).unwrap());
            assert_eq!(decode(&tx).and_then(|v| v.peers()), Some(solo));
        }
    }
}

#[test]
fn a_delayed_snapshot_rewinds_a_reversing_platform_and_its_rider() -> Result<()> {
    let mut b = CollisionBuilder::default();
    let slab = |z, top| Bounds::new(Vec3::new(-100., -100., z), Vec3::new(100., 100., top));
    b.cuboid(slab(-8., 0.), SOLID, 2)?;
    b.cuboid(slab(1., 27.), TRIGGER, 1)?;
    let map = Map::compile(Level {
        collision: b.finish(),
        models: vec![],
        entities: Entities::parse(
            br#"
        {"classname" "worldspawn"}
        {"classname" "trigger_multiple" "spawnflags" "1"
         "OnStartTouch" "lift,Open,,0,1"
         "OnEndTouch" "lift,Close,,0,-1"}
        {"classname" "func_movelinear" "targetname" "lift" "movedir" "-90 0 0"
         "speed" "100" "movedistance" "64"}
    "#
            .to_vec(),
        )?,
    })?;
    for delay in 1..=14u32 {
        let mut auth = initial();
        auth.view.player.ground = Some(2);
        let cfg = Physics::BHOP;
        let mut client = Client::new(cfg, &auth);
        let mut sender = Sender::default();
        let mut receiver = Receiver::new(TOKEN);
        let mut delayed = Vec::new();
        for tick in 1..=90 {
            // Lose the jump on the upstream path. Locally, leaving the short
            // trigger makes the lift start descending much earlier.
            let mut cmd = UserCmd::default();
            if tick == 10 {
                cmd.buttons = buttons::JUMP;
            }
            client.predict(&map, cmd);
            map.step(
                &cfg,
                &mut auth.view.player,
                &mut auth.io,
                UserCmd::default(),
            );
            auth.view.tick = tick;
            if tick == 8 {
                sender
                    .send(TOKEN, &auth.view, &auth.io, None, |packet| {
                        let s = receiver.accept(&map, &decode(packet).unwrap()).unwrap();
                        assert!(client.reconcile(&map, &s).unwrap().matched);
                    })
                    .unwrap();
            }
            if tick == 22 {
                let frame = sender
                    .send(TOKEN, &auth.view, &auth.io, Some(8), |packet| {
                        delayed.extend_from_slice(packet)
                    })
                    .unwrap();
                assert!(frame.delta);
                assert_eq!(map.brush_offsets(&auth.io).next(), Some((2, Vec3::Z * 21.)));
                assert_ne!(
                    map.brush_offsets(&client.current.io).next(),
                    map.brush_offsets(&auth.io).next()
                );
            }
            if tick == 22 + delay {
                assert_ne!(client.current.player, auth.view.player);
                assert_ne!(client.current.io, auth.io);
                let s = receiver.accept(&map, &decode(&delayed).unwrap()).unwrap();
                let fix = client.reconcile(&map, &s).unwrap();
                assert!(!fix.matched);
                assert_eq!(fix.replayed, delay as usize);
            }
            if tick >= 22 + delay {
                assert_eq!(client.current.player, auth.view.player);
                assert_eq!(client.current.io, auth.io);
            }
        }
        assert!(map.brush_offsets(&auth.io).next().is_none());
        assert_eq!(auth.view.player.position.z, EPSILON);
    }
    Ok(())
}

fn channels(rate: TickRate) -> Result<(auth::Session, auth::Session)> {
    let addr = "127.0.0.1:1024".parse()?;
    let gate = auth::Gate::new()?;
    let hello = Hello {
        nonce: 123,
        identity: Identity::default(),
        name: "peer".try_into()?,
    };
    let client = auth::Initiator::new(hello)?;
    let cookie = gate.cookie(addr, hello, 100).unwrap();
    let reply = client.answer(&decode(&cookie).unwrap()).unwrap();
    let verified = gate.validate(addr, &decode(&reply).unwrap(), 100).unwrap();
    let (mut server, offer) = verified.offer(ServerInfo {
        name: "server".try_into()?,
        map: "course".try_into()?,
        identity: hello.identity,
        physics: Physics {
            rate,
            ..Physics::SURF
        },
        mode: carve_sim::Mode::Surf,
        players: 0,
        capacity: 32,
        practice: true,
        zones: true,
        replays: true,
        mapvote: true,
        ssj: true,
        strafetrainer: true,
        fastdl: false,
    })?;
    let (_, mut client, join) = client.accept(&offer, None)?;
    let protected = client.seal(&join).unwrap();
    assert_eq!(server.open(&protected).unwrap().kind, PacketKind::Join);
    Ok((server, client))
}

#[test]
fn signed_bidirectional_generation_replacement_tombstones_and_recovery() -> Result<()> {
    use reliable::{Channel, Key};
    for rate in TickRate::ALL {
        let (mut server, mut client) = channels(rate)?;
        let token = server.token();
        let mut a = Channel::default();
        let mut b = Channel::default();
        let mut down = Link::new(0x65325)?;
        let mut up = Link::new(0x9993)?;
        let mut current = vec![];
        let mut menu = None;
        let mut chosen = None;
        let mut recovered = 0;
        let mut replays = 0;
        let mut replaced = false;
        assert!(
            a.publish(Key::Course, Some(vec![0; 72 * 1024 + 1].into()))
                .is_err()
        );
        for tick in 0..rate.ticks(20.0) {
            match tick {
                0 => {
                    a.publish(Key::Course, Some(vec![1; 72 * 1024].into()))?;
                    a.publish(Key::Menu, Some(vec![1; 1203].into()))?;
                }
                7 => {
                    a.publish(Key::Course, Some(vec![2; 72003].into()))?;
                }
                180 => {
                    assert_eq!(current, vec![2; 72003]);
                    assert_eq!(menu.as_deref(), Some(vec![1; 1203].as_slice()));
                    b.publish(Key::Select, Some(vec![7; 9].into()))?;
                }
                280 => {
                    assert_eq!(chosen.as_deref(), Some(vec![7; 9].as_slice()));
                    a.publish(Key::Menu, None)?;
                }
                500 => {
                    assert!(menu.is_none());
                    b = Channel::default();
                    current.clear();
                }
                501..=650 if tick % 15 == 1 && current.is_empty() => {
                    up.send(
                        tick,
                        &client.seal(&Channel::recover(token).unwrap()).unwrap(),
                        false,
                    );
                }
                _ => {}
            }
            let mut burst = 0;
            a.emit(token, tick, false, |data| {
                down.send(tick, &server.seal(data).unwrap(), (12..=23).contains(&tick));
                burst += 1;
            })
            .unwrap();
            assert!(burst <= 6);
            b.emit(token, tick, false, |data| {
                up.send(tick, &client.seal(data).unwrap(), false)
            })
            .unwrap();
            down.queue.retain(|(due, data)| {
                if *due > tick {
                    return true;
                }
                let Some(p) = client.open(data) else {
                    replays += 1;
                    return false;
                };
                let r = b.receive(&p, false).unwrap();
                if let Some(ack) = r.ack {
                    up.send(tick, &client.seal(&ack).unwrap(), false);
                }
                if let Some(v) = r.update {
                    match v.key {
                        Key::Course => {
                            let value = v.value.unwrap();
                            assert!(value.iter().all(|&x| x == 2));
                            replaced = true;
                            current = value;
                            if tick > 500 {
                                recovered += 1;
                            }
                        }
                        Key::Menu => menu = v.value,
                        _ => panic!("unexpected update"),
                    }
                }
                false
            });
            up.queue.retain(|(due, data)| {
                if *due > tick {
                    return true;
                }
                let Some(p) = server.open(data) else {
                    replays += 1;
                    return false;
                };
                let r = a.receive(&p, true).unwrap();
                if let Some(ack) = r.ack {
                    down.send(tick, &server.seal(&ack).unwrap(), false);
                }
                if let Some(v) = r.update {
                    assert_eq!(v.key, Key::Select);
                    chosen = v.value;
                }
                false
            });
        }
        assert!(
            replaced
                && recovered > 0
                && replays > 0
                && down.lost > 0
                && up.lost > 0
                && a.settled()
                && b.settled()
        );
        assert_eq!(current, vec![2; 72003]);
        assert!(menu.is_none());
        println!(
            "{} Hz reliable up/down loss {}/{} duplicate rejects {replays}, full recoveries {recovered}",
            rate.label(),
            up.lost,
            down.lost
        );
    }
    Ok(())
}

#[test]
fn generation_stops_slot_blending_even_when_cut_byte_wraps() {
    let mut peers = PeerView::default();
    let mut p = Peers {
        world_epoch: 12,
        tick: 1,
        ..Default::default()
    };
    p.occupants[3] = SessionId(40);
    p.poses[3] = Some(Avatar::default());
    peers.receive(p.clone());
    p.tick += 1;
    p.occupants[3] = SessionId(262);
    p.poses[3].as_mut().unwrap().position = Vec3::X * 64.;
    peers.receive(p.clone());
    assert_eq!(peers.sample(0.25)[3], p.poses[3]);
    p.tick += 1;
    p.world_epoch += 1;
    p.poses[3].as_mut().unwrap().position = Vec3::X * 95.;
    peers.receive(p.clone());
    assert_eq!(peers.sample(0.25)[3], p.poses[3]);
}

#[test]
fn padded_crv13_hello_receives_an_older_readable_upgrade_error() {
    let mut h = encode::hello(
        0,
        Hello {
            nonce: 4321,
            identity: Identity::default(),
            name: Name::from("runner").unwrap(),
        },
    )
    .unwrap();
    assert!(upgrade_reply(&h).is_none());
    h[3] = 13;
    h[13] = 13;
    h[14] = 13;
    h[15] = 31;
    assert!(upgrade_reply(&h).is_none());
    let n = h.len() - 4;
    let crc = crc32fast::hash(&h[..n]);
    h[n..].copy_from_slice(&crc.to_le_bytes());
    let reply = upgrade_reply(&h).unwrap();
    assert!(reply.len() <= h.len());
    assert_eq!(&reply[..4], b"CRV\x0d");
    assert_eq!(reply[4], PacketKind::Reject as u8);
    assert_eq!(&reply[5..13], &4321u64.to_le_bytes());
    assert!(reply.windows(7).any(|s| s == b"Upgrade"));
}
