use super::*;
use carve_sim::game::ReplayTimeline;
use winit::keyboard::KeyCode;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Scrub {
    Back,
    Pause,
    Step,
    Speed(u8),
    Stage(i8),
    Tick(u32),
    Exit,
}
const ACTIONS: [Scrub; 10] = [
    Scrub::Back,
    Scrub::Pause,
    Scrub::Step,
    Scrub::Speed(1),
    Scrub::Speed(2),
    Scrub::Speed(4),
    Scrub::Speed(8),
    Scrub::Stage(-1),
    Scrub::Stage(1),
    Scrub::Exit,
];
impl Scrub {
    pub fn key(k: KeyCode) -> Option<Self> {
        use KeyCode::*;
        Some(match k {
            ArrowLeft | Comma => Self::Back,
            ArrowRight | Period => Self::Step,
            Space => Self::Pause,
            PageUp => Self::Stage(-1),
            PageDown => Self::Stage(1),
            Home => Self::Tick(0),
            End => Self::Tick(u32::MAX),
            Escape => Self::Exit,
            _ => return None,
        })
    }
    pub fn apply(self, g: &mut Game) {
        let s = g.view.hud;
        let arg = match self {
            Self::Exit => {
                g.enqueue("!spec off");
                return;
            }
            Self::Pause => label!("pause"),
            Self::Back => label!("back"),
            Self::Step => label!("step"),
            Self::Speed(q) => label!("speed {}", f32::from(q) / 4.),
            Self::Stage(d) => label!(
                "stage {}",
                s.stage
                    .saturating_add_signed(d.into())
                    .clamp(1, s.stages.max(1))
            ),
            Self::Tick(t) => label!("tick {t}"),
        };
        g.enqueue(&label!("!seek {arg}"));
    }
    /// Same logical coordinates as the one-draw HUD.
    pub fn hit(size: [f32; 2], p: [f32; 2], t: ReplayTimeline) -> Option<Self> {
        let [x, y, w] = bar(size)?;
        let [u, v] = [p[0] - x, p[1] - y];
        if !(0. ..=w).contains(&u) {
            return None;
        }
        if (0. ..30.).contains(&v) {
            return Some(Self::Tick(
                (((u - 16.) / (w - 32.)).clamp(0., 1.) * t.last as f32).round() as u32,
            ));
        }
        if !(30. ..68.).contains(&v) {
            return None;
        }
        ACTIONS.get((u * 10. / w) as usize).copied()
    }
}
fn bar([w, h]: [f32; 2]) -> Option<[f32; 3]> {
    let l = (w - 44.).min(760.);
    (h >= 400. && w >= 630.).then_some([(w - l) * 0.5, h - 183., l])
}
impl Canvas<'_> {
    pub(super) fn scrub(&mut self, t: ReplayTimeline) {
        let Some([x, y, w]) = bar(self.size) else {
            return;
        };
        self.modal([x, y, w, 68.]);
        let length = w - 32.;
        let end = length * t.tick as f32 / t.last.max(1) as f32;
        self.rect([x + 16., y + 14., length, 4.], 2., KEY);
        self.rect([x + 16., y + 14., end, 4.], 2., MINT);
        self.rect([x + 11. + end, y + 11., 10., 10.], 5., PAPER);
        let state = if t.quarters == 0 { "PLAY" } else { "PAUSE" };
        for (i, text) in [
            "-1", state, "+1", "0.25x", "0.5x", "1x", "2x", "STG -", "STG +", "EXIT",
        ]
        .iter()
        .enumerate()
        {
            let cx = x + (i as f32 + 0.5) * w * 0.1;
            let on = ACTIONS[i] == Scrub::Speed(t.quarters) || t.quarters == 0 && i == 1;
            if on {
                self.rect([cx - w * 0.05 + 3., y + 30., w * 0.1 - 6., 28.], 5., MINT);
            }
            self.center(
                Small,
                text,
                cx,
                y + 44.,
                if on {
                    DARK
                } else if i == 9 {
                    SAND
                } else {
                    PAPER
                },
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn pointer_and_keyboard_share_scrub_actions() {
        let t = ReplayTimeline {
            tick: 12,
            last: 161,
            quarters: 4,
            cin: true,
            trainer: 101,
        };
        let size = [1280., 720.];
        assert_eq!(Scrub::hit(size, [640., 553.], t), Some(Scrub::Tick(81)));
        assert_eq!(
            Scrub::hit(size, [374., 581.], t),
            Scrub::key(KeyCode::Space)
        );
        assert_eq!(Scrub::hit(size, [589., 581.], t), Some(Scrub::Speed(2)));
        for key in [
            KeyCode::Digit1,
            KeyCode::Digit2,
            KeyCode::Digit3,
            KeyCode::Digit4,
        ] {
            assert_eq!(Scrub::key(key), None);
        }
        assert_eq!(Scrub::hit(size, [374., 671.], t), None);
    }
}
#[cfg(test)]
#[test]
fn all_menu_rows_hit_native_coordinates() {
    for size in [[1000., 560.], [660., 330.]] {
        let height = (size[1] - 24_f32).min(355.);
        let y = (size[1] - height) * 0.5;
        for i in 0..6 {
            assert_eq!(
                plugin_item(
                    size,
                    [82., y + 73. + (i as f32 + 0.5) * (height - 122.) / 6.]
                ),
                Some(i + 1)
            );
        }
        for i in 0..3 {
            assert_eq!(
                plugin_item(size, [40. + 104. * i as f32, y + height - 25.]),
                Some(i + 7)
            );
        }
        assert_eq!(plugin_item(size, [360., y + 128.]), None);
    }
}
