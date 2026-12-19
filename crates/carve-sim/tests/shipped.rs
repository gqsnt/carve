use carve_sim::*;
#[path = "../src/environment.rs"]
mod environment;
use anyhow::Result;
use environment::trace;
#[test]
fn shipped_surf() -> Result<()> {
    environment::check_traces()?;
    let cfg = Physics::SURF;
    assert_eq!(cfg.rate, TickRate::Source);
    assert_eq!(cfg.bunnyhop_cap, Some(1.2));
    assert!(!cfg.autobhop && !cfg.jump_align && cfg.ramp_fix);
    assert_eq!(
        trace(cfg)?,
        "9d531918fc770bbf934d7c725b4150a0f63eff819fb7bce5c0bca187139aa8d9"
    );
    Ok(())
}

#[test]
fn shipped_bhop() -> Result<()> {
    let cfg = Physics::BHOP;
    assert_eq!(cfg.rate, TickRate::Hundred);
    assert_eq!(cfg.bunnyhop_cap, None);
    assert!(cfg.autobhop && cfg.jump_align && cfg.ramp_fix);
    assert_eq!(
        trace(cfg)?,
        "f5ac36543dccd815481e4686d06bf133367e18149476fa01b95295d0be7e7733"
    );
    Ok(())
}
