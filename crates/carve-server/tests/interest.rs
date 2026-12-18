#[allow(dead_code)]
mod common;
use anyhow::Result;
use carve_net::{PeerView, SessionId, decode, encode};
use carve_server::interest::{Interest, Slots};
use carve_sim::Vec3;
#[test]
fn dense_pad_and_separated_cells_bound_probes_and_preserve_generations() -> Result<()> {
    let mut world = common::server()?;
    const N: usize = 500;
    world.set_capacity(N)?;
    for i in 0..N {
        world.join(&format!("peer{i}"), false)?;
    }
    let mut grid = Interest::new(N);
    let mut views = vec![Slots::default(); N];
    let mut pass = |frame| {
        grid.rebuild(&world);
        for (i, view) in views.iter_mut().enumerate() {
            let list = grid.select(&world, i, view, 0, frame);
            assert_eq!(list.poses.iter().flatten().count(), 31);
            assert!(!list.occupants.contains(&world.session(i).unwrap().session));
            let mut ids = list.occupants;
            ids.sort_unstable_by_key(|s| s.0);
            assert!(ids.windows(2).all(|p| p[0] != p[1]));
        }
        assert!(grid.probes <= N * 64);
    };
    pass(0);
    let stats = allocation_counter::measure(|| pass(1));
    assert_eq!(stats.count_total, 0);
    let previous = views[0].session(1);
    let distant = world.session(200).unwrap().session;
    world.session_mut(200).unwrap().runner.player.position = Vec3::splat(9000.);
    grid.rebuild(&world);
    let list = grid.select(&world, 0, &mut views[0], 2, 1);
    assert_eq!(views[0].session(1), previous);
    assert!(!list.occupants.contains(&distant));
    // Switching the eye to the distant runner prioritizes their neighborhood.
    world.session_mut(201).unwrap().runner.player.position = Vec3::splat(9001.);
    world.watch(0, distant)?;
    grid.rebuild(&world);
    let list = grid.select(&world, 0, &mut views[0], 0, 2);
    assert!(!list.occupants.contains(&distant));
    let neighbor = world.session(201).unwrap().session;
    let j = list.occupants.iter().position(|v| *v == neighbor).unwrap();
    assert!(list.poses[j].is_some());
    world.command(0, "!spec off")?;
    for i in 1..N {
        world.session_mut(i).unwrap().runner.player.position =
            Vec3::new(i as f32 * 36. + 2400., 0., 0.)
    }
    grid.rebuild(&world);
    let mut first = grid.select(&world, 0, &mut views[0], 2, 2);
    first.tick = 1;
    let mut next = grid.select(&world, 0, &mut views[0], 2, 3);
    next.tick = 2;
    assert!(next.held.count_ones() >= 21);
    let packet = encode::peers(42, &next).unwrap();
    assert_eq!(decode(&packet).unwrap().peers(), Some(next.clone()));
    let mut client = PeerView::default();
    let held = (next.held & !first.held).trailing_zeros() as usize;
    assert!(client.receive(first));
    assert!(client.receive(next.clone()));
    assert!(client.sample(1.)[held].is_some());
    next.tick += 1;
    next.occupants[held] = SessionId(52);
    client.receive(next);
    assert!(client.sample(1.)[held].is_none());
    Ok(())
}
