//! Run unmodified demo channel definitions against disposable maps in CI.
//! The ignored variant substitutes the operator's read-only BSP directory.
mod fixtures;
use anyhow::{Context, Result, ensure};
use carve_net::{ServerInfo, auth::Issuer};
use carve_plugins::NetworkCompetition;
use carve_server::{
    ServerConfig, ServerRuntime,
    runtime::{Lifecycle, Pool, Presence},
};
use fixtures::{Fixture, MAPS};
use std::{
    path::Path,
    time::{Duration, Instant},
};

fn active(h: &ServerRuntime, name: &str) -> Option<Instant> {
    h.worlds().find_map(|(id, state, map, _)| match state {
        Lifecycle::Active if name == map => h.lease(id.generation),
        _ => None,
    })
}

fn rotate(h: &mut ServerRuntime, from: &str, to: &str) -> Result<()> {
    let lease = active(h, from).context("missing head")?;
    let t = lease - Duration::from_secs(1);
    let start = Instant::now();
    loop {
        h.step(t)?;
        ensure!(
            start.elapsed() < Duration::from_secs(30),
            "preload timed out for {to}"
        );
        if h.worlds()
            .any(|(_, s, m, _)| m == to && s == Lifecycle::Preparing)
        {
            break;
        }
        std::thread::yield_now()
    }
    assert_eq!(active(h, from), Some(lease));
    assert_eq!(
        h.worlds()
            .filter(|(_, s, _, _)| *s == Lifecycle::Preparing)
            .count(),
        1
    );
    h.step(lease)?;
    assert!(active(h, to).is_some());
    assert!(
        h.worlds()
            .any(|(_, s, m, _)| m == from && matches!(s, Lifecycle::Overtime { .. }))
    );
    Ok(())
}

fn demo(mode: &str, n: usize, port: u16, real: bool, ranked: bool) -> Result<()> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../config");
    let mut c = ServerConfig::read(&root.join(format!("{mode}-eu.toml")))?;
    assert_eq!(c.mode, mode);
    assert_eq!(c.bind.port(), port);
    assert_eq!(
        c.database.file_name().unwrap().to_str(),
        Some(format!("{mode}-eu.sqlite").as_str())
    );
    assert_eq!(c.extensions.runner.len() + c.extensions.world.len(), 0);
    assert_eq!(
        c.plugins,
        ["practice", "zones", "replays", "mapvote", "admin"]
    );
    assert_eq!(c.network_competition()?, NetworkCompetition::Practice);
    assert_eq!(
        (c.hub.capacity, c.hub.max_worlds, c.hub.tail_reserve),
        (500, n * 2, n)
    );
    assert_eq!(c.hub.landing.as_deref(), Some("beginner"));
    assert_eq!(
        (
            c.hub.min_version,
            c.hub.rotation_seconds,
            c.hub.overtime_seconds,
            c.hub.countdown_seconds
        ),
        (20, 900, 360, 15)
    );
    c.hub.validate()?;
    assert_eq!(c.hub.channels.len(), n);
    let mut pools = Vec::new();
    let spacing = 900 / n as u32;
    for (i, s) in c.hub.channels.iter().enumerate() {
        assert_eq!(s.id, (i + 1) as u16);
        assert_eq!(s.slug, ["beginner", "intermediate", "expert"][i]);
        assert_eq!(s.lease_offset, i as u32 * spacing);
        assert_eq!(s.presence, Presence::AlwaysHot);
        let Pool::NamedCycle(maps) = &s.pool else {
            anyhow::bail!("missing map cycle")
        };
        pools.push(maps.clone());
    }
    let dir = Fixture::with_maps(&if real {
        vec![]
    } else {
        c.mapcycle.iter().map(String::as_str).collect()
    })?;
    c.database = dir.0.join("hub.sqlite");
    c.hub.key_file = dir.0.join("identity.seed");
    c.bind = "127.0.0.1:0".parse()?;
    c.cache_enabled = false;
    c.maps_dir = if real {
        std::env::var("MAPS")?.into()
    } else {
        dir.0.clone()
    };
    if ranked {
        c.auth.issuer = Issuer::generate()?.public_key();
        assert_eq!(c.network_competition()?, NetworkCompetition::Ranked);
    }
    let rotation = c.prepare(None, None)?;
    let start = Instant::now();
    let mut h = ServerRuntime::bind(rotation)?;
    let info = h.info().context("discovery")?;
    assert_eq!(info.has(ServerInfo::RANKED), ranked);
    assert_eq!(
        info.physics.rate.interval().as_nanos(),
        if mode == "bhop" {
            10_000_000
        } else {
            15_000_000
        }
    );
    assert_eq!(h.worlds().count(), n);
    let lease = active(&h, &pools[0][0]).context("landing")?;
    assert!(lease >= start + Duration::from_secs(900));
    for (i, pool) in pools.iter().enumerate() {
        assert_eq!(
            active(&h, &pool[0]),
            Some(lease + Duration::from_secs(i as u64 * u64::from(spacing)))
        );
    }
    let w = h.landing_mut().context("no landing")?;
    let id = w.join("voter", false)?;
    assert!(
        w.command(id, &format!("!nominate {}", pools[1][0]))
            .is_err()
    );
    w.command(id, &format!("!nominate {}", pools[0][1]))?;
    w.leave(id);
    for pool in &pools {
        rotate(&mut h, &pool[0], &pool[1])?;
    }
    assert_eq!(h.worlds().filter(|(_, s, _, _)| s.active()).count(), n);
    assert_eq!(h.traffic().plugin_errors, 0);
    Ok(())
}
#[test]
fn staggered_alpha_channels() -> Result<()> {
    for ranked in [false, true] {
        demo("surf", 3, 27025, false, ranked)?;
        demo("bhop", 2, 27026, false, ranked)?;
    }
    Ok(())
}
#[test]
#[ignore = "requires MAPS containing all demo BSPs"]
fn installed_alpha_channels() -> Result<()> {
    demo("surf", 3, 27025, true, true)?;
    demo("bhop", 2, 27026, true, true)
}
#[test]
fn standalone_preloads_and_holds_overtime_without_expanding_its_pool() -> Result<()> {
    let f = Fixture::new()?;
    let mut c = f.config();
    c.hub.enabled = false;
    c.hub.rotation_seconds = 60;
    c.mapcycle.truncate(2);
    let mut h = ServerRuntime::bind(c.prepare(Some(MAPS[3]), None)?)?;
    assert_eq!(h.worlds().count(), 1);
    let w = h.landing_mut().context("head")?;
    assert_eq!(w.arena.name, MAPS[3]);
    let id = w.join("voter", false)?;
    assert!(w.command(id, &format!("!nominate {}", MAPS[2])).is_err());
    w.command(id, &format!("!nominate {}", MAPS[1]))?;
    rotate(&mut h, MAPS[3], MAPS[0])?;
    assert_eq!(h.worlds().count(), 2);
    assert_eq!(h.population(), 1);
    Ok(())
}
#[test]
fn legacy_config_has_an_actionable_migration_message() -> Result<()> {
    let f = Fixture::new()?;
    for name in ["ssj", "strafetrainer", "race", "knockout", "wrpace"] {
        let mut c = f.config();
        c.plugins.push(name.into());
        let err = c
            .prepare(None, None)
            .err()
            .context("accepted obsolete plugin")?;
        assert!(err.to_string().contains("remove legacy"));
    }
    for text in [
        concat!("discord", "_wr = 'obsolete'"),
        "[hub]\nrally_enabled = true",
    ] {
        let path = f.0.join("old.toml");
        std::fs::write(&path, text)?;
        let err = ServerConfig::read(&path).unwrap_err();
        assert!(err.to_string().contains("config/server.toml"));
    }
    let mut c = f.config();
    c.competition = Some(NetworkCompetition::Ranked);
    assert!(
        c.prepare(None, None)
            .err()
            .context("accepted ranked without issuer")?
            .to_string()
            .contains("trusted Ed25519 issuer")
    );
    Ok(())
}
