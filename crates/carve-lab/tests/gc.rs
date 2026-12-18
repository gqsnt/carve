//! Exercise the real maintenance executable against a live, independent storage worker.
use anyhow::{Context, Result, ensure};
use carve_db::{BlobStore, FileBlobStore, Kind, StorageService};
use std::{fs, path::Path, process::Command};

fn sweep(cmd: &mut Command, ok: bool, expected: &str) -> Result<()> {
    let output = cmd.output()?;
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    eprint!("{text}");
    ensure!(
        ok == output.status.success() && text.contains(expected),
        "unexpected GC response"
    );
    Ok(())
}

fn exercise(
    live: StorageService,
    blobs: FileBlobStore,
    command: impl Fn() -> Command,
) -> Result<()> {
    let path = blobs.path(blobs.put(Kind::Ghost, b"orphan")?);
    sweep(&mut command(), true, "orphans=1 bytes=6 deleted=false")?;
    let denied = "realm is active; stop all servers before destructive gc";
    sweep(command().arg("--delete"), false, denied)?;
    drop(blobs);
    sweep(command().arg("--delete"), false, denied)?;
    assert!(path.exists());
    drop(live);
    sweep(
        command().arg("--delete"),
        true,
        "orphans=1 bytes=6 deleted=true",
    )?;
    assert!(!path.exists());
    sweep(&mut command(), true, "orphans=0 bytes=0 deleted=false")?;
    Ok(())
}

#[test]
fn sqlite_gc() -> Result<()> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../target/tests")
        .join(format!(
            "gc-{}-{}",
            std::process::id(),
            std::time::UNIX_EPOCH.elapsed()?.as_nanos()
        ));
    fs::create_dir_all(&root)?;
    let path = root.join("test.sqlite");
    let worker = StorageService::sqlite(&path, &[])?;
    let blobs = FileBlobStore::for_db(&path)?;
    exercise(worker, blobs, || {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_carve-lab"));
        cmd.arg("gc-blobs").arg(&path);
        cmd
    })?;
    let lock = root.join("test.sqlite.blobs/.carve-realm.lock");
    fs::remove_file(&lock)?;
    let contents = fs::read(&path)?;
    let entries = || -> Result<std::collections::BTreeSet<_>> {
        fs::read_dir(&root)?.map(|e| Ok(e?.file_name())).collect()
    };
    let before = entries()?;
    assert_eq!(before.len(), 2);
    let status = Command::new(env!("CARGO_BIN_EXE_carve-lab"))
        .arg("gc-blobs")
        .arg(&path)
        .status()?;
    ensure!(
        status.success() && !lock.exists(),
        "dry run created a lock file"
    );
    assert_eq!(before, entries()?);
    assert_eq!(contents, fs::read(&path)?);
    eprintln!("stopped dry run left database bytes, sidecars and blob directory unchanged");
    fs::remove_dir_all(root).context("cleanup")?;
    Ok(())
}

#[cfg(feature = "postgres")]
#[test]
#[ignore = "tools/bench/pg-cluster.sh"]
fn postgres_gc() -> Result<()> {
    let root = std::path::PathBuf::from(std::env::var("PGHOST")?).canonicalize()?;
    let scratch = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../scratch")
        .canonicalize()?;
    let dsn = std::env::var("CARVE_TEST_POSTGRES")?;
    ensure!(
        root.parent() == Some(&scratch)
            && root
                .file_name()
                .and_then(|x| x.to_str())
                .is_some_and(|s| s.starts_with("pg-test-"))
            && root.join("data/postmaster.pid").is_file()
            && dsn
                == format!(
                    "host={} dbname=postgres user={}",
                    root.display(),
                    std::env::var("PGUSER")?
                ),
        "private test cluster required"
    );
    let path = root.join("gc-blobs");
    let blobs = FileBlobStore::new(&path)?;
    let worker = StorageService::postgres(&dsn, blobs.clone(), &[])?;
    let command = |path: &Path| {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_carve-lab"));
        cmd.args(["gc-blobs", "--postgres-env", "CARVE_TEST_POSTGRES"])
            .arg(path);
        cmd
    };
    // A second process using the wrong directory cannot sidestep the PG lock.
    let other = root.join("other");
    fs::create_dir(&other)?;
    sweep(
        command(&other).arg("--delete"),
        false,
        "realm is active; stop all servers before destructive gc",
    )?;
    exercise(worker, blobs, || command(&path))
}
