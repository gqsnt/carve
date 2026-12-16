use super::*;
use carve_net::world::{HubSummary, Navigate, Role};

struct Grid {
    x: f32,
    y: f32,
    width: f32,
    height: f32,
    split: f32,
    rows: f32,
    rows_height: f32,
    step: f32,
    side: bool,
}
impl Grid {
    fn new([w, h]: [f32; 2], hub: &HubSummary) -> Self {
        let side = w >= 855.;
        let width = (w - 32.).min(if side { 984. } else { 735. });
        let party_rows = if side { hub.party.len() } else { 0 };
        let count = hub.worlds.len().max(party_rows).max(3) as f32;
        let head = if h < 440. { 82. } else { 116. };
        let footer = if h < 440. { 35. } else { 65. };
        let step = ((h - 28. - head - footer) / count).clamp(12., 60.);
        let height = head + count * step + footer;
        let x = (w - width) * 0.5;
        let y = (h - height) * 0.5;
        let split = x + width - if side { 265. } else { 10. };
        Self {
            x,
            y,
            width,
            height,
            split,
            rows: y + head,
            rows_height: count * step,
            step,
            side,
        }
    }
}
pub fn world_item(
    size: [f32; 2],
    point: [f32; 2],
    hub: &HubSummary,
    current: u32,
) -> Option<Navigate> {
    if size[0] < 630. || size[1] < 315. {
        return None;
    }
    let grid = Grid::new(size, hub);
    let [x, y] = point;
    if y < grid.rows || x < grid.x + 12. || x >= grid.x + grid.width - 12. {
        return None;
    }
    let index = ((y - grid.rows) / grid.step) as usize;
    if x >= grid.split {
        if !grid.side {
            return None;
        }
        return hub.party.get(index).map(|p| Navigate::Join(p.session));
    }
    let row = hub.worlds.get(index)?;
    (row.epoch != current && row.role != Role::Draining).then_some(Navigate::World(row.epoch))
}
impl Canvas<'_> {
    pub(super) fn worlds(&mut self, hub: &HubSummary, epoch: u32, name: &str) {
        let [w, h] = self.size;
        let Grid {
            x,
            y,
            width,
            height,
            split,
            rows,
            rows_height,
            step,
            side,
        } = Grid::new(self.size, hub);
        let short = h < 440.;
        let head = y + if short { 28. } else { 40. };
        let end = x + width;
        self.rect([0., 0., w, h], 0., [2, 7, 15, 126]);
        self.plate([x, y, width, height]);
        self.mark(x + 37., head);
        self.text(
            Label,
            self.fit(Label, name, width - 320.),
            x + 64.,
            head,
            PAPER,
        );
        let total = hub.worlds.iter().map(|w| u32::from(w.players)).sum::<u32>();
        self.right(
            Body,
            &label!("{total} here     /     {} online", hub.total),
            end - 28.,
            head,
            SUB,
        );
        self.rect(
            [
                x + 20.,
                head + if short { 21. } else { 34. },
                width - 40.,
                1.,
            ],
            0.,
            LINE,
        );
        let title = rows - if short { 14. } else { 20. };
        self.text(Small, "WORLDS", x + 27., title, MINT);
        self.text(Small, "COURSE", x + 173., title, SUB);
        self.right(Small, "RUNNERS", split - 30., title, SUB);
        for (i, map) in hub.worlds.iter().enumerate() {
            let cy = rows + (i as f32 + 0.5) * step;
            let selected = map.epoch == epoch;
            let accent = match map.role {
                Role::Featured => MINT,
                Role::Rally => SAND,
                Role::Overtime => [164, 182, 255, 255],
                Role::Draining => SUB,
            };
            if selected {
                self.rect(
                    [x + 15., cy - step * 0.46, split - x - 25., step * 0.92],
                    6.,
                    [31, 67, 72, 223],
                );
                self.rect([x + 15., cy - step * 0.3, 3., step * 0.60], 1.5, MINT);
            } else if step > 20. {
                self.rect(
                    [x + 23., cy + step * 0.5 - 1., split - x - 52., 1.],
                    0.,
                    LINE,
                );
            }
            if i < 9 {
                if step > 28. {
                    self.rect([x + 27., cy - 12., 25., 24.], 5., KEY)
                }
                self.center(Small, &label!("{}", i + 1), x + 39., cy, PAPER);
            }
            self.text(Small, map.role.label(), x + 64., cy, accent);
            let f = if step > 28. { Body } else { Small };
            self.text(
                f,
                self.fit(f, &map.map, split - x - 345.),
                x + 173.,
                cy,
                if map.role == Role::Draining {
                    SUB
                } else {
                    PAPER
                },
            );
            if selected {
                self.right(Small, "HERE", split - 99., cy, MINT)
            } else if let Some(t) = map.tier {
                self.right(Small, &label!("T{t}"), split - 99., cy, SUB)
            }
            self.right(f, &label!("{}", map.players), split - 32., cy, PAPER);
        }
        if side {
            self.rect([split, rows - 25., 1., rows_height + 25.], 0., LINE);
            self.text(Small, "PARTY", split + 23., title, SUB);
            if hub.party.is_empty() {
                self.text(Body, "Running solo", split + 23., rows + step * 0.55, PAPER);
                self.text(
                    Small,
                    "!party invite #id",
                    split + 23.,
                    rows + step * 1.35,
                    MINT,
                );
            }
            for (i, p) in hub.party.iter().enumerate() {
                let cy = rows + (i as f32 + 0.5) * step;
                let here = p.epoch == epoch;
                self.text(
                    Body,
                    self.fit(Body, &p.name, 135.),
                    split + 23.,
                    cy - if step >= 42. { 9. } else { 0. },
                    PAPER,
                );
                if step >= 42. {
                    let short = if i == 0 { "Leader" } else { "Runner" };
                    self.text(
                        Small,
                        &label!("{short}  #{}", p.session),
                        split + 23.,
                        cy + 11.,
                        SUB,
                    );
                }
                if !here {
                    self.rect([end - 92., cy - 13., 69., 26.], 5., [31, 74, 79, 255]);
                    self.center(Small, "Follow", end - 57., cy, MINT);
                } else {
                    self.right(Small, "Here", end - 27., cy, SUB)
                }
            }
        }
        let foot = y + height - if short { 16. } else { 31. };
        self.text(
            Small,
            "Click a world to join     /     F2   Scoreboard",
            x + 27.,
            foot,
            SUB,
        );
        if !hub.recommended.is_empty() {
            let label = label!("Active hub   {}", hub.recommended);
            self.right(
                Small,
                self.fit(Small, &label, width - 380.),
                end - 28.,
                foot,
                MINT,
            );
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use carve_net::{
        SessionId,
        world::{Member, WorldRow},
    };
    #[test]
    fn hit_targets_match_visible_generation_and_follow_identity() {
        let mut h = HubSummary::default();
        for (i, role) in [Role::Featured, Role::Overtime, Role::Draining]
            .into_iter()
            .enumerate()
        {
            h.worlds.push(WorldRow {
                epoch: i as u32 + 1,
                role,
                players: 2,
                map: Default::default(),
                tier: None,
            })
        }
        h.party.push(Member {
            session: SessionId(57),
            name: Default::default(),
            epoch: 2,
        });
        let size = [1280., 720.];
        let g = Grid::new(size, &h);
        let hit = |x, i| world_item(size, [x, g.rows + g.step * i], &h, 1);
        assert_eq!(hit(g.x + 40., 1.5), Some(Navigate::World(2)));
        assert_eq!(hit(g.x + 40., 2.5), None);
        assert_eq!(hit(g.x + 40., 0.5), None);
        assert_eq!(hit(g.split + 35., 0.5), Some(Navigate::Join(SessionId(57))));
    }
}
