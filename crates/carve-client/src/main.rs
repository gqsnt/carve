use anyhow::Result;
mod diagnostics;
mod native;
use carve_client::{offscreen, options::Options};
fn main() -> Result<()> {
    carve_sim::check_environment()?;
    let Some(o) = Options::from_env()? else {
        return Ok(());
    };
    diagnostics::install(&o.profile);
    if o.offscreen() {
        return offscreen::run(&o);
    }
    native::run(o)
}
