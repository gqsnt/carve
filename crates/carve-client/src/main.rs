#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

use anyhow::Result;
mod diagnostics;
mod native;
use carve_client::options::Options;
fn main() -> Result<()> {
    carve_sim::check_environment()?;
    let Some(o) = Options::from_env()? else {
        return Ok(());
    };
    diagnostics::install(&o.profile);
    #[cfg(feature = "qualification")]
    if o.offscreen() {
        return carve_client::offscreen::run(&o);
    }
    native::run(o)
}
