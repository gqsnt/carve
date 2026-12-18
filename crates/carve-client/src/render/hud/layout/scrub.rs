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
            Escape | Backspace => Self::Exit,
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
    pub fn interactive(ui: &Interface, size: [f32; 2], t: Option<ReplayTimeline>) -> bool {
        t.is_some() && !ui.studio.active && bar(ui, size).is_some()
    }

    pub fn hit(ui: &Interface, size: [f32; 2], p: [f32; 2], t: ReplayTimeline) -> Option<Self> {
        if ui.studio.active {
            return None;
        }
        let bounds = bar(ui, size)?;
        let w = bounds[2];
        let ([x, y, ..], scale) =
            ui.mode_hud
                .layout
                .scrub
                .resolve(size, ui.options.safe_zone, bounds);
        let [u, v] = [(p[0] - x) / scale, (p[1] - y) / scale];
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
fn bar(ui: &Interface, [w, h]: [f32; 2]) -> Option<[f32; 4]> {
    let l = (w - 44.).min(760.);
    (ui.hud
        && ui.panel == Panel::Play
        && !ui.cinema()
        && ui.mode_hud.show_scrub
        && h >= 400.
        && w >= 630.)
        .then_some([(w - l) * 0.5, h - 84., l, 68.])
}
impl Canvas<'_> {
    pub(super) fn scrub_preview(&mut self, ui: &Interface) {
        self.scrub(
            ui,
            ReplayTimeline {
                tick: 1,
                last: 3,
                quarters: 4,
                cin: false,
                trainer: 0,
            },
        );
    }

    pub(super) fn scrub(&mut self, ui: &Interface, t: ReplayTimeline) {
        let Some(bounds @ [x, y, w, _]) = bar(ui, self.size) else {
            return;
        };
        self.field = Some(bounds);
        self.modal(bounds);
        let halo = self.halo;
        self.halo = false;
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
        self.halo = halo;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn hidden_transport_rejects_clicks_and_ultrawide_drag_tracks_the_cursor() -> anyhow::Result<()>
    {
        use crate::interface::studio::{Region, Regions};
        use crate::render::hud::atlas;
        let t = ReplayTimeline {
            tick: 100,
            last: 200,
            quarters: 4,
            cin: true,
            trainer: 83,
        };
        let scale = atlas::scale(3440, 1440);
        let size = [3440. / scale, 1440. / scale];
        let mut ui = Interface::default();
        let initial = [size[0] * 0.5, size[1] - 68.];
        assert!(!Scrub::interactive(&ui, size, Some(t)));
        assert_eq!(Scrub::hit(&ui, size, initial, t), None);
        for (k, a) in [
            (KeyCode::Space, Scrub::Pause),
            (KeyCode::ArrowLeft, Scrub::Back),
            (KeyCode::ArrowRight, Scrub::Step),
            (KeyCode::PageUp, Scrub::Stage(-1)),
            (KeyCode::PageDown, Scrub::Stage(1)),
            (KeyCode::Home, Scrub::Tick(0)),
            (KeyCode::End, Scrub::Tick(u32::MAX)),
            (KeyCode::Escape, Scrub::Exit),
            (KeyCode::Backspace, Scrub::Exit),
        ] {
            assert_eq!(Scrub::key(k), Some(a));
        }
        let a = atlas::Atlas::new(scale, false)?;
        let mut data = Vec::new();
        let mut c = Canvas {
            halo: true,
            field: None,
            a: &a,
            data: &mut data,
            size,
        };
        let draw = |c: &mut Canvas, ui: &Interface| {
            let mut boxes = Regions::default();
            c.data.clear();
            c.group(ui, &mut boxes, Region::Scrub, |c| c.scrub(ui, t));
            assert!(c.halo);
            c.text(Body, "A", 30., 30., PAPER);
            assert_eq!(c.data.last().unwrap().style[0], -3.);
            boxes
        };
        ui.edit_hud();
        ui.mode_hud.show_scrub = true;
        let boxes = draw(&mut c, &ui);
        assert!(Scrub::hit(&ui, size, initial, t).is_none());
        ui.studio_press(size, &boxes, initial);
        assert_eq!(ui.studio.selected, Region::Scrub as usize);
        let next = [initial[0] + 256. / scale, initial[1] - 216. / scale];
        ui.studio_drag(size, next);
        ui.studio.release();
        let shifted = draw(&mut c, &ui);
        let [x, y, w, h] = shifted[Region::Scrub as usize];
        let actual = (x - boxes[Region::Scrub as usize][0]) * scale;
        assert!((actual - 256.).abs() < 0.001, "{actual}");
        assert!((y + 16. - next[1]).abs() < 0.001);
        ui.studio_press(size, &shifted, [x + w, y + h]);
        ui.studio_drag(size, [x + w * 1.25, y + h * 1.25]);
        ui.studio.release();
        let [u, v, width, height] = draw(&mut c, &ui)[Region::Scrub as usize];
        assert_eq!((width, height), (950., 85.));
        assert_eq!(ui.mode_hud.layout.scrub.percent, 125);
        assert_eq!(Scrub::hit(&ui, size, [u + width / 2., v + 20.], t), None);
        ui.close_studio(true);
        assert!(Scrub::interactive(&ui, size, Some(t)));
        assert_eq!(Scrub::hit(&ui, size, initial, t), None);
        assert_eq!(
            Scrub::hit(&ui, size, [u + width / 2., v + 20.], t),
            Some(Scrub::Tick(100))
        );
        for (i, act) in ACTIONS.iter().enumerate() {
            assert_eq!(
                Scrub::hit(&ui, size, [u + width * (i as f32 + 0.5) / 10., v + 55.], t),
                Some(*act)
            );
        }
        assert!(!Scrub::interactive(&ui, [500., 300.], Some(t)));
        assert!(!Scrub::interactive(&ui, size, None));
        println!(
            "3440x1440 safe-zone drag=256px actual={actual} resized={width}x{height} buttons=10"
        );
        Ok(())
    }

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
        let mut ui = Interface::default();
        ui.mode_hud.show_scrub = true;
        assert_eq!(
            Scrub::hit(&ui, size, [640., 652.], t),
            Some(Scrub::Tick(81))
        );
        assert_eq!(
            Scrub::hit(&ui, size, [374., 680.], t),
            Scrub::key(KeyCode::Space)
        );
        assert_eq!(
            Scrub::hit(&ui, size, [589., 680.], t),
            Some(Scrub::Speed(2))
        );
        for key in [
            KeyCode::Digit1,
            KeyCode::Digit2,
            KeyCode::Digit3,
            KeyCode::Digit4,
        ] {
            assert_eq!(Scrub::key(key), None);
        }
        assert_eq!(Scrub::hit(&ui, size, [374., 713.], t), None);
    }
}
