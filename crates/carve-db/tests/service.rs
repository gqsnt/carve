#![cfg(feature = "test-support")]
use anyhow::{Result, ensure};
use carve_db::*;
use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

fn sanctions(target: AccountId) -> Decision {
    Decision {
        actor: AccountId(21),
        action: Action::Ban {
            target,
            until: None,
            network: None,
        },
        reason: "policy replication".into(),
    }
}

#[test]
fn sqlite_retry_after_failed_publication_without_another_write() -> Result<()> {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../target/tests")
        .join(format!(
            "policy-{}-{}",
            std::process::id(),
            std::time::UNIX_EPOCH.elapsed()?.as_nanos()
        ));
    std::fs::create_dir_all(&dir)?;
    let path = dir.join("policy.db");
    let primary = StorageService::sqlite(&path, &[])?;
    let mut worlds = (0..10)
        .map(|i| primary.world(&format!("map_{i}"), i))
        .collect::<Result<Vec<_>>>()?;
    let mut external = Sqlite::open(&path)?;
    let observed = primary.counters();
    let before = external.cursor()?;
    let victim = AccountId(86);
    observed
        .fail_next_policy_read
        .store(true, Ordering::Release);
    external.moderate(sanctions(victim))?;
    let goal = external.cursor()?;
    assert_eq!(goal, before + 1);
    let start = Instant::now();
    let mut errors = 0;
    while !worlds
        .iter()
        .all(|w| w.access().is_some_and(|a| a.banned(victim, None, 0)))
    {
        for w in &mut worlds {
            if let Err(e) = w.poll() {
                ensure!(e.to_string().contains("injected policy"), "{e:#}");
                errors += 1;
            }
        }
        ensure!(start.elapsed() < Duration::from_secs(2), "missing retry");
        std::thread::sleep(Duration::from_millis(2))
    }
    assert_eq!(errors, 10);
    assert_eq!(observed.injected.load(Ordering::Acquire), 1);
    assert_eq!(observed.policy_reads.load(Ordering::Acquire), 2);
    assert_eq!(observed.published.load(Ordering::Acquire), goal);
    assert_eq!(observed.full_loads.load(Ordering::Acquire), 10);
    assert_eq!(observed.score_queries.load(Ordering::Acquire), 10);
    assert_eq!(external.cursor()?, goal);
    println!(
        "sqlite transient failure=1 retries=1 subscriptions=10 no further commit epoch={goal}"
    );
    drop((worlds, primary, external));
    std::fs::remove_dir_all(dir)?;
    Ok(())
}
