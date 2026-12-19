//! Exercise the real binary. The library's unit-test build always includes fixtures.
use anyhow::Result;
use std::process::Command;

#[test]
fn capture_cli_is_opt_in() -> Result<()> {
    let run = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_carve-client"))
            .arg("--no-config")
            .args(args)
            .output()
    };
    let help = run(&["--help"])?;
    assert!(help.status.success());
    let usage = String::from_utf8(help.stdout)?;
    assert!(usage.contains("--connect"));
    for flag in ["--render", "--camera", "--benchmark", "--freeze-reference"] {
        assert_eq!(usage.contains(flag), cfg!(feature = "qualification"));
    }
    // A malformed frame count must fail before window or GPU creation.
    let bad = run(&["--benchmark", "0"])?;
    assert!(!bad.status.success());
    let expected = if cfg!(feature = "qualification") {
        "frame count"
    } else {
        "unknown option --benchmark"
    };
    let error = String::from_utf8(bad.stderr)?;
    assert!(error.contains(expected), "{error}");
    Ok(())
}
