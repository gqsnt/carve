//! Player-initiated map interactions. The trace world contains no players.
use super::*;
use carve_bsp::collision::PLAYERCLIP;

// Source MASK_SOLID ignores invisible player clips (often in front of
// recessed switches). A shot can also pass a grate, but hits a window.
const USE_MASK: u32 = PLAYER_SOLID & !PLAYERCLIP;
const SHOT_MASK: u32 = (USE_MASK & !8) | 0x0400_0000;

pub(super) const TOUCH: u16 = 256;
const DAMAGE: u16 = 512;
pub(super) const USE: u16 = 1024;

impl Tick<'_> {
    fn trace_tool(&self, distance: f32, half: f32, mask: u32) -> Trace {
        let eye = self.p.eye();
        let end = eye + self.p.look().axes().0 * distance;
        let radius = Vec3::splat(half);
        self.map
            .world(self.io)
            .trace(eye, end, Bounds::new(-radius, radius), mask)
    }

    fn usable_button(&self, id: Id) -> bool {
        matches!(self.map.nodes.get(id as usize),Some(Node{kind:Kind::Button{activation,..},..}) if activation&USE!=0)
    }

    pub(super) fn use_target(&self) -> Id {
        if self.cfg.revision == SimRevision::V1 {
            return self
                .map
                .node_id(self.trace_tool(80., 0., PLAYER_SOLID).entity);
        }
        // Prefer a precise aim. Keep the 80-unit glass and door reach.
        // Fall back to a small solid hull for narrow, recessed buttons.
        // The hull sweeps against intervening walls too.
        let ray = self.trace_tool(96., 0., USE_MASK);
        let direct = self.map.node_id(ray.entity);
        if self.usable_button(direct) || (direct != NONE && ray.fraction * 96. <= 80.) {
            return direct;
        }
        let hull = self.trace_tool(84., 12., USE_MASK);
        let id = self.map.node_id(hull.entity);
        if !hull.start_solid && self.usable_button(id) {
            id
        } else {
            NONE
        }
    }

    pub(super) fn press(&mut self, id: Id, source: u16) {
        let Some(&Node {
            kind: Kind::Button { wait, activation },
            brush,
            filter,
            ..
        }) = self.map.nodes.get(id as usize)
        else {
            return;
        };
        if self.cfg.revision == SimRevision::V2
            && (activation & source == 0 || !self.map.passes(filter, self.io))
        {
            return;
        }
        if self.map.enabled(id, &self.io.switches) && self.cooldown(id, wait) {
            if self.out.button_pressed == 0 {
                self.out.button_pressed = brush;
            }
            self.fire(id, Event::Press);
        }
    }

    pub(super) fn attack(&mut self) {
        let weapon = self.out.movement.attack;
        if weapon == crate::Weapon::Empty {
            return;
        }
        let hit = self.trace_tool(
            weapon.range(),
            0.,
            if weapon == crate::Weapon::Knife {
                USE_MASK
            } else {
                SHOT_MASK
            },
        );
        let id = self.map.node_id(hit.entity);
        let Some(&Node { kind, filter, .. }) = self.map.nodes.get(id as usize) else {
            return;
        };
        if hit.start_solid
            || !self.map.enabled(id, &self.io.switches)
            || !self.map.passes(filter, self.io)
        {
            return;
        }
        match kind {
            Kind::Button { .. } => {
                // OnDamaged is independent of Press and its return delay.
                self.fire(id, Event::Damaged);
                self.press(id, DAMAGE);
            }
            Kind::Breakable { glass: true, .. } => {
                self.fire(id, Event::Damaged);
                self.break_panel(id);
            }
            _ => {}
        }
    }
}
