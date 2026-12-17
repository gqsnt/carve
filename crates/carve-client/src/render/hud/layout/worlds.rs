use super::*;
use carve_net::world::{
    DirectoryRow, DirectoryState as State, HubSummary, Member, Navigate, Personal, flags,
};

const PAGE: usize = 9;
#[derive(Clone, Copy)]
pub struct WorldPage<'a> {
    hub: &'a HubSummary,
    personal: Option<&'a Personal>,
    current: u32,
    page: usize,
}
impl<'a> WorldPage<'a> {
    pub fn new(game: &'a Game, page: usize) -> Option<Self> {
        let mut p = Self {
            hub: game.hub()?,
            personal: game.personal(),
            current: game.view.world_epoch,
            page,
        };
        p.page = p.page.min(p.pages() - 1);
        Some(p)
    }
    fn pages(self) -> usize {
        (self.hub.worlds.len() + self.personal.map_or(0, |p| p.private_worlds.len()))
            .div_ceil(PAGE)
            .max(1)
    }
    pub fn turn(self, forward: bool) -> usize {
        if forward {
            (self.page + 1).min(self.pages() - 1)
        } else {
            self.page.saturating_sub(1)
        }
    }
    fn party(self) -> &'a [Member] {
        self.personal.map_or(&[], |p| p.party.as_slice())
    }
    fn rows(self) -> impl Iterator<Item = (usize, &'a DirectoryRow)> {
        self.hub
            .worlds
            .iter()
            .chain(self.personal.into_iter().flat_map(|p| &p.private_worlds))
            .enumerate()
            .skip(self.page * PAGE)
            .take(PAGE)
    }
    pub fn select(self, index: usize) -> Option<Navigate> {
        let (i, row) = self.rows().nth(index)?;
        row.navigate(self.current, i, self.personal.map_or(0, |p| p.viewer_caps))
    }
}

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
    fn new([w, h]: [f32; 2], page: WorldPage<'_>) -> Self {
        let side = w >= 855.;
        let width = (w - 32.).min(if side { 984. } else { 735. });
        let party_rows = if side { page.party().len() } else { 0 };
        let count = page.rows().count().max(party_rows).max(3) as f32;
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
pub fn world_item(size: [f32; 2], point: [f32; 2], page: WorldPage<'_>) -> Option<Navigate> {
    if size[0] < 630. || size[1] < 315. {
        return None;
    }
    let grid = Grid::new(size, page);
    let [x, y] = point;
    if y < grid.rows || x < grid.x + 12. || x >= grid.x + grid.width - 12. {
        return None;
    }
    let index = ((y - grid.rows) / grid.step) as usize;
    if x >= grid.split {
        if !grid.side {
            return None;
        }
        return page
            .party()
            .get(index)
            .filter(|p| p.epoch != 0 && p.epoch != page.current)
            .map(|p| Navigate::Join(p.session));
    }
    page.select(index)
}
impl Canvas<'_> {
    pub(super) fn worlds(&mut self, page: WorldPage<'_>, name: &str) {
        let hub = page.hub;
        let epoch = page.current;
        let party = page.party();
        let caps = page.personal.map_or(0, |p| p.viewer_caps);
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
        } = Grid::new(self.size, page);
        let short = h < 440.;
        let head = y + if short { 28. } else { 40. };
        let end = x + width;
        self.rect([0., 0., w, h], 0., [2, 7, 15, 126]);
        self.modal([x, y, width, height]);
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
        let pages = page.pages();
        let heading = if pages > 1 {
            label!("WORLDS    {} / {pages}", page.page + 1)
        } else {
            label!("WORLDS")
        };
        self.text(Small, &heading, x + 27., title, MINT);
        self.text(Small, "COURSE", x + 187., title, SUB);
        self.right(Small, "RUNNERS", split - 30., title, SUB);
        for (i, (index, map)) in page.rows().enumerate() {
            let cy = rows + (i as f32 + 0.5) * step;
            let selected = map.epoch != 0 && map.epoch == epoch;
            let accent = match map.state {
                State::Active if map.flags & flags::PRIVATE != 0 => SAND,
                State::Active => MINT,
                State::Overtime => [164, 182, 255, 255],
                _ => SUB,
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
            self.text(
                Small,
                self.fit(Small, &map.label, 113.),
                x + 64.,
                cy,
                accent,
            );
            let f = if step > 28. { Body } else { Small };
            self.text(
                f,
                self.fit(
                    f,
                    match map.state {
                        State::Dormant => "Dormant",
                        State::Preparing => "Preparing…",
                        _ => map.map.as_ref().map_or("—", |m| m.as_str()),
                    },
                    split - x - 383.,
                ),
                x + 187.,
                cy,
                if map.state == State::Draining {
                    SUB
                } else {
                    PAPER
                },
            );
            let (badge, color) = if selected {
                (label!("HERE"), MINT)
            } else if map.locked(index, caps) {
                (label!("LOCKED"), SAND)
            } else if map.state == State::Overtime {
                (label!("OVERTIME"), SUB)
            } else if map.state == State::Draining {
                (label!("DRAINING"), SUB)
            } else if map.flags & flags::WATCH_ONLY != 0 {
                (label!("WATCH"), SAND)
            } else if map.flags & flags::UNRANKED != 0 {
                (label!("UNRANKED"), SAND)
            } else if map.flags & flags::PRIVATE != 0 {
                (label!("PRIVATE"), SAND)
            } else if let Some(t) = map.tier {
                (label!("T{t}"), SUB)
            } else {
                (label!(""), SUB)
            };
            self.right(Small, &badge, split - 111., cy, color);
            self.right(
                Small,
                &label!("{}/{}", map.players, map.capacity),
                split - 30.,
                cy,
                PAPER,
            );
        }
        if side {
            self.rect([split, rows - 25., 1., rows_height + 25.], 0., LINE);
            self.text(Small, "PARTY", split + 23., title, SUB);
            if party.is_empty() {
                self.text(Body, "Running solo", split + 23., rows + step * 0.55, PAPER);
                self.text(
                    Small,
                    "!party invite #id",
                    split + 23.,
                    rows + step * 1.35,
                    MINT,
                );
            }
            for (i, p) in party.iter().enumerate() {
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
                if p.epoch == 0 {
                    self.right(Small, "Private", end - 27., cy, SUB)
                } else if !here {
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
            if pages > 1 {
                "PgUp / PgDn   Pages     /     F2   Scoreboard"
            } else {
                "Click a world to join     /     F2   Scoreboard"
            },
            x + 27.,
            foot,
            SUB,
        );
        if hub.hidden_rooms > 0 {
            self.right(
                Small,
                &label!(
                    "{} private room{}",
                    hub.hidden_rooms,
                    if hub.hidden_rooms == 1 { "" } else { "s" }
                ),
                end - 28.,
                foot,
                SUB,
            );
        } else if !hub.recommended.is_empty() {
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
    use carve_net::SessionId;
    #[test]
    fn hit_targets_match_visible_generation_and_follow_identity() {
        let mut h = HubSummary::default();
        for (i, state) in [State::Active, State::Overtime, State::Draining]
            .into_iter()
            .enumerate()
        {
            h.worlds.push(DirectoryRow {
                epoch: i as u32 + 1,
                state,
                channel_id: 1,
                label: "Channel".try_into().unwrap(),
                flags: 0,
                capacity: 128,
                players: 2,
                map: Default::default(),
                tier: None,
            })
        }
        let mut p = Personal::default();
        p.party.push(Member {
            session: SessionId(57),
            name: Default::default(),
            epoch: 2,
        });
        let size = [1280., 720.];
        let page = WorldPage {
            hub: &h,
            personal: Some(&p),
            current: 1,
            page: 0,
        };
        let g = Grid::new(size, page);
        let hit = |x, i| world_item(size, [x, g.rows + g.step * i], page);
        assert_eq!(hit(g.x + 40., 1.5), Some(Navigate::World(2)));
        assert_eq!(hit(g.x + 40., 2.5), None);
        assert_eq!(hit(g.x + 40., 0.5), None);
        assert_eq!(hit(g.split + 35., 0.5), Some(Navigate::Join(SessionId(57))));
        let mut dormant = h.worlds[0].clone();
        dormant.state = State::Dormant;
        dormant.epoch = 0;
        dormant.flags = flags::CHANNEL | flags::LOCKED;
        for i in 4..=9 {
            dormant.channel_id = i;
            h.worlds.push(dormant.clone());
        }
        let mut private = h.worlds[0].clone();
        private.flags = flags::PRIVATE;
        private.epoch = 60;
        p.private_worlds.push(private);
        p.viewer_caps = 1 << 8;
        let mut page = WorldPage {
            hub: &h,
            personal: Some(&p),
            current: 1,
            page: 0,
        };
        assert_eq!(page.select(7), None);
        assert_eq!(page.select(8), Some(Navigate::Channel(9)));
        assert_eq!(page.select(9), None);
        page.page = page.turn(true);
        assert_eq!(page.select(0), Some(Navigate::World(60)));
        assert_eq!(page.turn(false), 0);
    }
}
