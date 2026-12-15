use anyhow::Result;
mod native;
use carve_client::{offscreen, options::Options};
fn main() -> Result<()> {
    let Some(o) = Options::from_env()? else {
        return Ok(());
    };
    if o.offscreen() {
        return offscreen::run(&o);
    }
    native::run(o)
}
