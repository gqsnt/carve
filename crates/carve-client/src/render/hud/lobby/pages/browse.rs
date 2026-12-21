use super::*;
use crate::lobby::BrowseAction as B;
use carve_net::{
    browse::{Jump, Provenance, Records},
    world::{Navigate, flags},
};
use carve_sim::Style;

impl Canvas<'_> {
    fn pager(&mut self, m: &mut Menu<'_>, a: Area, tip: &str) {
        let (page, pages) = m.browse.page(m.page == Page::Ranks);
        let y = a.footer;
        let right = a.end() - QUIT_GAP;
        let x = right - 295.;
        for (start, label, forward, enabled) in [
            (x, "Prev", false, page > 1),
            (right - 75., "Next", true, page < pages),
        ] {
            if enabled {
                self.chip(
                    m,
                    [start, y - 17., 75., 34.],
                    Action::Browse(B::Next(forward)),
                    label,
                    false,
                );
            } else {
                self.center(Body, label, start + 37., y, DULL);
            }
        }
        self.center(Mono, &caption!("Page {page}/{pages}"), x + 147., y, WHITE);
        let (s, c) = if let Some((note, error)) = &m.note {
            (note.as_str(), if *error { ALERT } else { MINT })
        } else if m.browse.pending {
            ("Loading…", DULL)
        } else {
            (tip, DULL)
        };
        self.text(Body, self.fit(Body, s, a.w - QUIT_GAP - 310.), a.x, y, c);
        self.quit_footer(m, a, true);
    }

    pub(super) fn hub_maps(&mut self, m: &mut Menu<'_>, mut a: Area) {
        self.workspace(m, a);
        let mut x = a.x + 243.;
        let selected = m.browse.channel;
        self.chip(
            m,
            [x, a.top, 57., 36.],
            Action::Browse(B::Channel(None)),
            "All",
            selected.is_none(),
        );
        x += 61.;
        let channels = || {
            m.source
                .live
                .worlds
                .iter()
                .filter(|d| d.row.flags & flags::CHANNEL != 0 && !d.locked)
        };
        let slots = ((a.end() - x) / 92.).floor().max(1.) as usize;
        let count = channels().count();
        let start = channels()
            .position(|d| Some(d.row.channel_id) == selected)
            .unwrap_or(0)
            .saturating_sub(slots / 2)
            .min(count.saturating_sub(slots));
        let width = ((a.end() - x) / count.min(slots).max(1) as f32).min(135.);
        for d in channels().skip(start).take(slots) {
            self.chip(
                m,
                [x, a.top, width - 4., 36.],
                Action::Browse(B::Channel(Some(d.row.channel_id))),
                &d.row.label,
                Some(d.row.channel_id) == selected,
            );
            x += width;
        }
        a.top += 49.;
        self.tiers(m, a, m.browse.tiers);
        self.field(
            m,
            [a.x + 650., a.top, a.w - 650., 35.],
            &m.source.live.query,
            "Search maps",
        );
        a.top += 48.;
        let Some(c) = &m.source.browse.catalog else {
            self.center(
                Label,
                if m.browse.pending {
                    "Loading maps…"
                } else {
                    "No maps available"
                },
                self.size[0] * 0.5,
                (a.top + a.bottom) * 0.5,
                WHITE,
            );
            self.pager(m, a, "F5 to refresh");
            return;
        };
        let rh = a.rows(m, 35., 37.);
        self.panel([a.x, a.top, a.w, a.bottom - a.top], UNDER);
        let map = a.x + 20.;
        let tier = a.x + a.w * 0.39;
        let format = a.x + a.w * 0.48;
        let pr = a.x + a.w * 0.685;
        let wr = a.x + a.w * 0.843;
        for (x, label) in [
            (map, "MAP"),
            (tier, "TIER"),
            (format, "FORMAT"),
            (pr, "PR"),
            (wr, "WR"),
        ] {
            self.text(Small, label, x, a.top + 20., DULL);
        }
        for i in m.out.offset..(m.out.offset + m.out.visible).min(c.rows.len()) {
            let row = &c.rows[i];
            let y = a.top + 37. + (i - m.out.offset) as f32 * rh;
            let col = self.row_highlight(
                m,
                [a.x + 6., y, a.w - 22., rh - 1.],
                Action::Browse(B::Map(i)),
                i,
            );
            let cy = y + rh * 0.5;
            if row.running_channel.is_some() {
                self.rect([map - 8., cy - 3., 6., 6.], 3., MINT);
            }
            self.text(
                Body,
                self.fit(Body, &row.map, tier - map - 16.),
                map + 5.,
                cy,
                col,
            );
            self.text(Mono, &tier_name(row.tier), tier, cy, DULL);
            self.text(
                Body,
                self.fit(
                    Body,
                    &format_name((!row.unavailable).then_some(row.stages), row.bonuses),
                    pr - format - 7.,
                ),
                format,
                cy,
                DULL,
            );
            self.text(
                Mono,
                &stamp(row.pr_ns),
                pr,
                cy,
                if row.pr_ns.is_some() { MINT } else { DULL },
            );
            self.text(
                Mono,
                &stamp(row.wr_ns),
                wr,
                cy,
                if row.wr_ns.is_some() { GOLD } else { DULL },
            );
        }
        if c.rows.is_empty() {
            self.center(
                Body,
                "No matching maps",
                self.size[0] / 2.,
                (a.top + a.bottom) * 0.5,
                DULL,
            );
        }
        self.scrollbar(m, a, a.top + 40.);
        self.pager(
            m,
            a,
            &caption!(
                "{} map{}   ·   {}   ·   Select a map to view records",
                c.total,
                plural(c.total),
                c.board_label
            ),
        );
    }

    fn rank_header(&mut self, m: &mut Menu<'_>, a: Area, r: &Records) {
        let y = a.top - 45.;
        let mut x = a.end();
        if m.live.is_vip() {
            let (label, on) = if !m.live.solo() {
                ("Solo Room", false)
            } else if m.live.map == Some(r.map.map) {
                ("Close Solo Room", false)
            } else {
                ("Set Room Map", true)
            };
            let width = self.width(Body, label) + 35.;
            self.chip(
                m,
                [x - width, y - 19., width, 38.],
                Action::Browse(B::Room),
                label,
                on,
            );
            x -= width + 7.;
        }
        if let Some(channel) = r.map.running_channel {
            if m.live.current_channel() == Some(channel) {
                self.right(Body, "Playing", x, y, MINT);
                x -= 84.;
            } else if let Some(d) = m
                .source
                .live
                .worlds
                .iter()
                .find(|d| d.row.channel_id == channel && d.row.flags & flags::CHANNEL != 0)
            {
                let label = caption!("Join {}", d.row.label);
                let width = (self.width(Body, &label) + 35.).min(201.);
                self.chip(
                    m,
                    [x - width, y - 19., width, 38.],
                    Action::World(Navigate::Channel(channel)),
                    &label,
                    true,
                );
                x -= width + 7.;
            }
        } else if r.can_nominate {
            if m.live.tools.nominated == Some(r.map.map) {
                self.right(Body, "Nominated", x, y, MINT);
            } else {
                self.chip(
                    m,
                    [x - 121., y - 19., 121., 38.],
                    Action::Browse(B::Nominate),
                    "Nominate",
                    true,
                );
            }
            x -= 125.;
        } else if !m.live.current_hub {
            self.right(Body, "Playing", x, y, MINT);
            x -= 84.;
        }
        let start = a.x + 103.;
        self.text(
            Time,
            self.fit(Time, &r.map.map, x - start - 12.),
            start,
            y - 10.,
            WHITE,
        );
        let tier = r
            .map
            .tier
            .map_or_else(|| caption!("Untiered"), |n| caption!("T{n}"));
        let info = caption!(
            "{tier}   ·   {}   ·   {} completion{}",
            format_name(Some(r.map.stages), r.map.bonuses),
            r.total,
            plural(r.total)
        );
        self.text(
            Small,
            self.fit(Small, &info, x - start - 8.),
            start,
            y + 15.,
            DULL,
        );
    }

    fn selectors(&mut self, m: &mut Menu<'_>, a: Area, r: &Records) {
        let mut right = a.end();
        let t = a.top - 7.;
        for style in Style::ALL
            .into_iter()
            .rev()
            .filter(|s| r.available_styles & (1 << s.wire_id()) != 0)
        {
            let label = style.label();
            let width = self.width(Body, label) + 25.;
            right -= width;
            self.chip(
                m,
                [right, t, width, 32.],
                Action::Browse(B::Style(style)),
                label,
                r.board.style == style,
            );
            right -= 4.;
        }
        let stages = usize::from(r.map.stages);
        let current = if r.board.track != 0 {
            1 + stages
                + r.bonus_tracks
                    .iter()
                    .position(|&n| n == r.board.track)
                    .unwrap_or(0)
        } else {
            usize::from(r.board.stage)
        };
        let total = stages + r.bonus_tracks.len() + 1;
        let width = if stages > 99 || r.bonus_tracks.last().is_some_and(|&n| n > 99) {
            70.
        } else {
            53.
        };
        let overflow = a.x + 82. + (total - 1) as f32 * width > right - 10.;
        let mut left = a.x;
        if overflow {
            for (x, forward, key) in [(left, false, "←"), (right - 44., true, "→")] {
                self.chip(
                    m,
                    [x, t, 35., 32.],
                    Action::Browse(B::Cycle {
                        style: false,
                        forward,
                    }),
                    key,
                    false,
                );
            }
            left += 39.;
            right -= 44.;
        }
        let n = (((right - left - 30.) / width).floor().max(1.) as usize).min(total);
        let start = current.saturating_sub(n / 2).min(total - n);
        for i in start..start + n {
            let (track, stage, label) = if i == 0 {
                (0, 0, caption!("Main"))
            } else if i <= stages {
                (0, i as u16, caption!("S{i}"))
            } else {
                let b = r.bonus_tracks[i - 1 - stages];
                (b, 0, caption!("B{b}"))
            };
            let w = if i == 0 { 78. } else { width };
            self.chip(
                m,
                [left, t, w - 4., 32.],
                Action::Browse(B::Course { track, stage }),
                &label,
                i == current,
            );
            left += w;
        }
    }

    fn record_stats(&mut self, m: &mut Menu<'_>, a: Area, r: &Records, here: bool) {
        let y = a.top + 60.;
        let width = a.w / if here { 4. } else { 3. };
        for (index, (name, value, color, action)) in [
            (
                "WR",
                stamp(r.map.wr_ns),
                GOLD,
                r.map.wr_ns.map(|_| Jump::Wr),
            ),
            ("PR", stamp(r.map.pr_ns), MINT, r.pr_rank.map(|_| Jump::Pr)),
            (
                "Your rank",
                r.pr_rank
                    .map_or_else(|| caption!("—"), |n| caption!("#{n}")),
                WHITE,
                None,
            ),
        ]
        .into_iter()
        .enumerate()
        {
            let x = a.x + index as f32 * width;
            let rect = [x, y - 23., width - 7., 46.];
            let hot = action.is_some_and(|j| self.hit(m, rect, Action::Browse(B::Jump(j))));
            self.rect(rect, 8., if hot { RAISED } else { UNDER });
            self.text(Body, name, x + 16., y, color);
            self.right(Mono, &value, x + width - 24., y, WHITE);
        }
        if here {
            self.chip(
                m,
                [a.x + 3. * width, y - 23., width, 46.],
                Action::Command("!ghost"),
                &caption!("Ghosts  ({}/6)", m.live.tools.count()),
                m.live.tools.count() != 0,
            );
        }
    }

    fn jumps(&mut self, m: &mut Menu<'_>, a: Area, r: &Records) {
        let y = a.top + 96.;
        let mut x = a.x;
        for i in 0..9 {
            let (jump, label, enabled, hot) = match i {
                0 => (Jump::Wr, caption!("WR"), true, r.highlight_rank == Some(1)),
                1 => (
                    Jump::Pr,
                    caption!("PR"),
                    r.pr_rank.is_some(),
                    r.pr_rank == r.highlight_rank,
                ),
                2 => (
                    Jump::Next,
                    caption!("Next"),
                    r.pr_rank.is_some_and(|n| n > 1),
                    false,
                ),
                _ => (
                    Jump::Group(i - 2),
                    caption!("G{}", i - 2),
                    true,
                    Some(r.group_cutoffs[usize::from(i - 3)]) == r.highlight_rank,
                ),
            };
            let w = if i == 2 { 66. } else { 53. };
            if enabled {
                self.chip(
                    m,
                    [x, y, w - 4., 33.],
                    Action::Browse(B::Jump(jump)),
                    &label,
                    hot,
                );
            } else {
                self.center(Body, &label, x + w * 0.5, y + 16., DULL);
            }
            x += w;
        }
        let field = (a.w - 570.).min(271.);
        self.field(
            m,
            [a.end() - field - 57., y, field, 33.],
            &m.source.browse.jump,
            "#rank or player",
        );
        self.chip(
            m,
            [a.end() - 51., y, 51., 33.],
            Action::Browse(B::Find),
            "→",
            true,
        );
    }

    pub(super) fn record_page(&mut self, m: &mut Menu<'_>, mut a: Area) {
        self.chip(
            m,
            [a.x, a.top - 63., 87., 36.],
            Action::Browse(B::Back),
            "← Back",
            false,
        );
        let Some(r) = &m.source.browse.records else {
            self.center(
                Label,
                if m.browse.pending {
                    "Loading records…"
                } else {
                    "Records unavailable"
                },
                a.x + a.w * 0.5,
                (a.top + a.bottom) * 0.5,
                WHITE,
            );
            self.pager(m, a, "F5 to refresh");
            return;
        };
        let here = m.live.map == Some(r.map.map);
        self.rank_header(m, a, r);
        self.selectors(m, a, r);
        self.record_stats(m, a, r, here);
        if r.total == 0 {
            self.center(
                Label,
                "No records yet",
                a.x + a.w * 0.5,
                (a.top + a.bottom + 75.) * 0.5,
                DULL,
            );
            self.pager(m, a, "F5 to refresh");
            return;
        }
        self.jumps(m, a, r);
        a.top += 140.;
        let rh = a.rows(m, 30., 32.);
        let rank = a.x + 19.;
        let group = a.x + 96.;
        let player = a.x + 165.;
        let share = here && m.live.network;
        let diff = a.end()
            - if share {
                397.
            } else if here {
                301.
            } else {
                165.
            };
        let time = diff - 150.;
        self.panel([a.x, a.top, a.w, a.bottom - a.top], UNDER);
        for (x, label) in [
            (rank, "RANK"),
            (group, "GROUP"),
            (player, "RUNNER"),
            (time, "TIME"),
            (diff, "DIFF"),
        ] {
            self.text(Small, label, x, a.top + 16., DULL);
        }
        for i in m.out.offset..(m.out.offset + m.out.visible).min(r.rows.len()) {
            let row = &r.rows[i];
            let y = a.top + 32. + rh * (i - m.out.offset) as f32;
            let cy = y + rh * 0.5;
            let rect = [a.x + 7., y, a.w - 22., rh - 1.];
            let cutoff = r.group_cutoffs.contains(&row.rank);
            let hit = self.hit(m, rect, Action::Row(i));
            if row.is_pr || r.highlight_rank == Some(row.rank) {
                self.rect(rect, 6., ACTIVE);
                self.rect([a.x + 7., y + 4., 3., rh - 8.], 1., MINT);
            } else if hit || i == m.out.selected {
                self.rect(rect, 6., RAISED);
            } else if cutoff {
                self.rect(rect, 6., [53, 47, 37, 240]);
            }
            let col = if cutoff || row.rank == 1 {
                GOLD
            } else if row.is_pr {
                MINT
            } else {
                WHITE
            };
            self.text(Mono, &caption!("#{}", row.rank), rank, cy, col);
            self.text(
                Body,
                &caption!("G{}", row.group),
                group,
                cy,
                if cutoff { GOLD } else { DULL },
            );
            if cutoff {
                self.rect([group + 26., cy - 2., 5., 5.], 2.5, GOLD);
            }
            let suffix = match row.provenance {
                Provenance::Imported => "  ·  Imported",
                Provenance::Unknown => "  ·  Legacy",
                _ => "",
            };
            self.text(
                Body,
                self.fit(
                    Body,
                    &caption!("{}{suffix}", row.player),
                    time - player - 13.,
                ),
                player,
                cy,
                if row.is_pr { MINT } else { WHITE },
            );
            self.text(Mono, &stamp(Some(row.elapsed_ns)), time, cy, col);
            let ms = row.diff_ns / 1_000_000;
            self.text(
                Mono,
                &caption!("+{}.{:03}", ms / 1000, ms % 1000),
                diff,
                cy,
                DULL,
            );
            if here {
                let active = m.live.active_record(row.record_token);
                let height = (rh - 4.).min(30.);
                let action = |spec| {
                    Action::Browse(B::Record {
                        generation: r.generation,
                        index: i as u8,
                        spec,
                    })
                };
                if share && row.provenance == Provenance::Verified {
                    self.chip(
                        m,
                        [a.end() - 282., cy - height / 2., 91., height],
                        Action::CopyLink(crate::link::Share::Row {
                            generation: r.generation,
                            index: i as u8,
                        }),
                        "Copy link",
                        false,
                    );
                }
                self.chip(
                    m,
                    [a.end() - 186., cy - height / 2., 71., height],
                    action(true),
                    "Spec",
                    false,
                );
                self.ghost_toggle(
                    m,
                    [a.end() - 110., cy - height / 2., 88., height],
                    action(false),
                    active,
                );
            }
        }
        self.scrollbar(m, a, a.top + 33.);
        self.pager(
            m,
            a,
            if here {
                "Spec starts paused   ·   Esc to view   ·   Space to play"
            } else {
                "Gold marks group cutoffs   ·   PgUp / PgDn to turn pages"
            },
        );
    }
}
