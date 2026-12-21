#[allow(dead_code)]
mod common;
use anyhow::Result;
use carve_db::Sqlite;
use carve_net::{Input, TickInput};
use carve_server::{Server, ServerConfig};
use carve_sim::{Physics, TickRate, UserCmd, game::Phase};

const N: usize = 32;
fn world(count: usize, rate: TickRate) -> Result<Server> {
    let mut db = Sqlite::memory()?;
    common::add_course(&mut db)?;
    let mut s = Server::new(
        common::arena()?,
        Physics {
            rate,
            ..Physics::BHOP
        },
        Box::new(db),
    )?;
    s.set_capacity(count.max(32))?;
    for i in 0..count {
        s.join(&format!("Runner{i}"), false)?;
    }
    Ok(s)
}
fn step(s: &mut Server, drive: bool) {
    let ticks = s.clock() + 1;
    let batch: [_; N] = std::array::from_fn(|i| {
        let p = s.session(i)?;
        Some(TickInput {
            tick: ticks,
            input: Input {
                cmd: UserCmd {
                    forward: if drive { 400. } else { 0. },
                    ..Default::default()
                },
                view_epoch: p.runner.view_epoch,
            },
            missing: false,
            line: None,
        })
    });
    let stats = s.tick(&batch);
    assert_eq!((stats.errors, stats.overflows), (0, 0));
}
#[test]
fn subject_card_only_publishes_the_current_running_attempt() -> Result<()> {
    let mut s = world(1, TickRate::Hundred)?;
    let serial = |s: &Server| s.course_context(0).unwrap().attempt;
    assert_eq!(serial(&s), None);
    let mut previous = None;
    for _ in 0..2 {
        for _ in 0..50 {
            step(&mut s, true);
        }
        let runner = &s.session(0).unwrap().runner;
        assert_eq!(runner.phase(), Phase::Running);
        assert_eq!(serial(&s), Some(runner.attempt()));
        assert_ne!(serial(&s), previous);
        previous = serial(&s);
        s.command(0, "!r")?;
        assert_eq!(serial(&s), None);
    }
    Ok(())
}

#[test]
fn event_tick_allocation_gate() -> Result<()> {
    let mut s = world(N, TickRate::Hundred)?;
    for _ in 0..50 {
        step(&mut s, true);
    }
    for i in 0..N {
        assert_eq!(s.view(i, 0).unwrap().hud.phase, Phase::Running);
    }
    let allocations = allocation_counter::measure(|| {
        for _ in 0..32 {
            step(&mut s, true);
        }
    });
    assert_eq!(allocations.count_total, 0);
    Ok(())
}

#[test]
fn zero_default_dispatch_and_allocation_free_views() -> Result<()> {
    let defaults = ServerConfig::default();
    assert!(defaults.extensions.runner.is_empty() && defaults.extensions.world.is_empty());
    assert_eq!(
        defaults.plugins,
        ["practice", "zones", "replays", "mapvote", "admin"]
    );
    let mut s = world(2, TickRate::Hundred)?;
    s.watch(1, s.session(0).unwrap().session)?;
    let mut allocations = 0;
    for _ in 0..10_000 {
        step(&mut s, false);
        allocations += allocation_counter::measure(|| {
            for id in 0..=1 {
                let v = std::hint::black_box(s.view(id, 0).unwrap());
                assert_eq!(v.focus.is_some(), id == 1);
                assert_eq!(v.widgets, Default::default());
                std::hint::black_box(s.session(id).unwrap().context());
            }
        })
        .count_total;
    }
    assert_eq!(allocations, 0);
    for id in 0..=1 {
        let session = s.session(id).unwrap();
        assert_eq!(session.runner.extension_dispatch_count(), 0);
        assert_eq!(session.runner.widget_epoch(), 0);
        assert!(session.widget_definitions().0.iter().all(Option::is_none));
        #[cfg(feature = "experimental-extensions")]
        assert!(session.runner.widgets().0.iter().all(Option::is_none));
    }
    assert_eq!(
        s.session(0).unwrap().runner.signals().unwrap().samples,
        10_000
    );
    Ok(())
}

#[test]
fn full_world_registered_admission_and_synchronized_finish() -> Result<()> {
    const COUNT: usize = carve_net::MAX_RUNNERS;
    let mut s = world(COUNT, TickRate::Hundred)?;
    assert_eq!(s.online(), COUNT);
    let mut batch = vec![None; COUNT];
    let mut finished = false;
    for tick in 1..=230 {
        for (i, p) in batch.iter_mut().enumerate() {
            *p = Some(TickInput {
                tick,
                input: Input {
                    cmd: UserCmd {
                        forward: 400.,
                        ..Default::default()
                    },
                    view_epoch: s.session(i).unwrap().runner.view_epoch,
                },
                missing: false,
                line: None,
            });
        }
        let stats = s.tick(&batch);
        assert_eq!(stats.players as usize, COUNT);
        assert_eq!((stats.errors, stats.overflows, stats.gaps), (0, 0, 0));
        if s.session(0).unwrap().runner.phase() == Phase::Finished {
            assert!((0..COUNT).all(|p| s.session(p).unwrap().runner.phase() == Phase::Finished));
            finished = true;
            break;
        }
    }
    assert!(finished);
    let last = &s.session(COUNT - 1).unwrap().runner;
    let (board, account) = (last.board(), last.id);
    s.flush_records()?;
    assert_eq!(s.host.boards().rank(board, account)?.total as usize, COUNT);
    Ok(())
}

#[test]
fn map_sheets_search_page_and_publish_without_allocating() -> Result<()> {
    use carve_net::{
        menu::{Choice, Kind},
        reliable::Channel,
    };
    let mut db = Sqlite::memory()?;
    let mut names: Vec<_> = (0..1_024)
        .rev()
        .map(|n| format!("bhop_run_{n:04}"))
        .collect();
    let allowed = names.clone();
    names.push("bhop_outside".into());
    db.install_catalog(&names)?;
    let mut setup = carve_plugins::Setup::for_map("test");
    setup.rotation = allowed.into();
    let mut s = Server::configured(common::arena()?, Physics::BHOP, Box::new(db), setup)?;
    let id = s.join("Visitor", false)?;
    let mut channel = Channel::server();
    for query in ["!maps", "/SM_maplist RUN", "say !MAPS"] {
        let allocations = allocation_counter::measure(|| {
            s.command(id, query).unwrap();
            for turn in 0..128 {
                let sheet = s.session(id).unwrap().sheet().unwrap();
                assert_eq!((sheet.kind, sheet.pages), (Kind::Maps, 205));
                assert_eq!(
                    sheet.maps[0].as_str(),
                    if turn % 2 == 0 {
                        "bhop_run_0000"
                    } else {
                        "bhop_run_0005"
                    }
                );
                channel.publish_sheet(Some(sheet)).unwrap();
                channel
                    .emit(23, turn, false, |p| {
                        std::hint::black_box(p);
                    })
                    .unwrap();
                let action = if turn % 2 == 0 {
                    Choice::Next
                } else {
                    Choice::Previous
                };
                s.ask(id, sheet.ask(action)).unwrap();
            }
            s.ask(
                id,
                s.session(id).unwrap().sheet().unwrap().ask(Choice::Close),
            )
            .unwrap();
            channel.publish_sheet(None).unwrap();
        });
        assert_eq!(allocations.count_total, 0, "{query} {allocations:?}");
    }
    assert!(s.command(id, "!nominate bhop_outside").is_err());
    assert!(s.command(id, "!nominate ../bhop_run_0000").is_err());
    s.command(id, "!nominate bhop_run_0000")?;
    s.command(id, "!rtv")?;
    assert_eq!(s.host.requested_change(), Some("bhop_run_0000"));
    Ok(())
}

#[cfg(not(feature = "experimental-extensions"))]
#[test]
fn default_build_rejects_optional_hosts_before_dispatch() -> Result<()> {
    for name in ["runner", "world"] {
        let c: ServerConfig = toml::from_str(&format!("[extensions]\n{name} = [\"reset\"]"))?;
        assert!(c.extensions.validate().is_err());
    }
    let mut s = world(1, TickRate::Hundred)?;
    assert!(s.command(0, "!mode reset").is_err());
    assert!(s.command(0, "!widget reset 1").is_err());
    assert_eq!(s.session(0).unwrap().runner.extension_dispatch_count(), 0);
    Ok(())
}
