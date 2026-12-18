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
                std::hint::black_box(s.session(id).unwrap().context());
            }
        })
        .count_total;
    }
    assert_eq!(allocations, 0);
    for id in 0..=1 {
        let r = &s.session(id).unwrap().runner;
        assert_eq!(r.extension_dispatch_count(), 0);
        assert!(r.widgets().0.iter().all(Option::is_none));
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
