//! Timing volumes shared by persistence, timer plugins and network display.
use super::Pose;
use crate::Bounds;
use anyhow::{Result, ensure};

pub const MAX_ZONES: usize = 512;

#[derive(Clone, Copy, PartialEq, Eq, Debug, PartialOrd, Ord)]
#[repr(u8)]
pub enum ZoneKind {
    Start,
    Finish,
    Stage,
    Checkpoint,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Zone {
    /// Zero is main, positive numbers are bonuses.
    pub track: u16,
    pub kind: ZoneKind,
    pub number: u16,
    /// Alternative volume of the same intermediate gate. Zero is primary.
    pub branch: u16,
    /// Entity index of an authored BSP brush union. Zero means an explicit
    /// axis-aligned box, including all imported timing coordinates.
    pub brush: u16,
    pub bounds: Bounds,
    pub spawn: Option<Pose>,
    /// Horizontal exit speed in units/s. Zero disables the limit.
    pub speed_limit: f32,
}

impl Zone {
    pub fn key(self) -> (u16, ZoneKind, u16) {
        (self.track, self.kind, self.number)
    }

    pub fn volume(self) -> (u16, ZoneKind, u16, u16) {
        (self.track, self.kind, self.number, self.branch)
    }

    pub fn validate(self) -> Result<()> {
        ensure!(
            self.branch == 0
                || (matches!(self.kind, ZoneKind::Stage | ZoneKind::Checkpoint)
                    && usize::from(self.branch) < MAX_ZONES),
            "invalid alternate gate"
        );
        let b = self.bounds;
        ensure!(
            b.valid()
                && b.min.abs().max(b.max.abs()).max_element() < 1e6
                && (b.max - b.min).min_element() > 0.,
            "invalid zone bounds"
        );
        ensure!((0.0..=1e6).contains(&self.speed_limit), "bad start limit");
        if let Some(p) = self.spawn {
            ensure!(
                p.position.is_finite()
                    && p.position.abs().max_element() < 1e6
                    && p.pitch.abs() <= 90.
                    && p.yaw.abs() <= 36000.,
                "bad zone spawn"
            );
        }
        Ok(())
    }
}
