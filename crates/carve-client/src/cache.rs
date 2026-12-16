//! A decode belongs to one level load, from transfer staging to activation.
use anyhow::Result;
use carve_bsp::collision::{Level, cooked as sim};
use carve_vis::scene::{Scene, cooked as vis};
use std::path::Path;

#[derive(Default, Debug)]
pub(crate) struct Reads {
    pub sim: u32,
    pub vis: u32,
}
impl Reads {
    pub fn simulation(count: &mut u32, path: &Path) -> Result<(Level, sim::Manifest)> {
        *count += 1;
        sim::open(path)
    }
    pub fn visual(count: &mut u32, path: &Path) -> Result<(Scene, vis::Manifest)> {
        *count += 1;
        vis::open(path)
    }
}
#[derive(Default)]
pub(crate) struct Decoded {
    pub sim: Option<Box<(Level, sim::Manifest)>>,
    pub vis: Option<Box<(Scene, vis::Manifest)>>,
    pub reads: Reads,
}
