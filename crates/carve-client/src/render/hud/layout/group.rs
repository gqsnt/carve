use super::*;
use carve_net::group::{Stage, Status};

impl Canvas<'_> {
    pub(super) fn group_bar(&mut self, game: &Game, debug: bool) {
        let Some(me) = game.view.group else { return };
        let [w, h] = self.size;
        let ns = game.physics.rate.interval().as_nanos() as u64;
        if me.freeze_ticks != 0 && h >= 410. {
            let time = u64::from(me.freeze_ticks) * ns;
            let number = label!("{}", time.div_ceil(1_000_000_000));
            let x = w * 0.5;
            let y = h * 0.38;
            self.plate([x - 70., y - 46., 140., 92.]);
            self.center(Small, "START IN", x, y - 24., SUB);
            self.center(Speed, &number, x, y + 8., MINT);
            self.rect(
                [
                    x - 54.,
                    y + 35.,
                    108. * (time % 1_000_000_000) as f32 / 1e9,
                    3.,
                ],
                1.5,
                MINT,
            );
        }
        let Some(group) = game.standings() else {
            return;
        };
        let target = game.view.focus.unwrap_or(me.user);
        let Some(rank) = group.rank(target) else {
            return;
        };
        let runner = &group.rows[rank - 1];
        let count = group.rows.len();
        let phase = match group.phase {
            Stage::Forming => label!("OPEN"),
            Stage::Countdown => label!("GRID"),
            Stage::Intermission => label!("NEXT ROUND"),
            Stage::Complete => label!("RESULTS"),
            Stage::Running if group.round == 0 => label!("SEEDING"),
            Stage::Running => label!("ROUND {}", group.round),
        };
        let row_time = |ticks| DurationText(u64::from(ticks) * ns);
        let color = |index| match index {
            0 => SAND,
            1 => [199, 220, 255, 255],
            2 => [255, 151, 108, 255],
            _ => SUB,
        };
        let mut y: f32 = if debug { 122. } else { 22. };
        if w < 1000. {
            y = y.max(116.);
        }
        let width = (w * 0.27).clamp(210., 298.);
        let x = w - width - 22.;
        let full = w >= 900. && h >= y + 350.;
        let num = if full { count.min(4) } else { 0 };
        self.plate([x, y, width, 106. + num as f32 * 27.]);
        self.text(
            Label,
            self.fit(Label, &group.title, width - 135.),
            x + 16.,
            y + 24.,
            PAPER,
        );
        self.right(Small, &phase, x + width - 16., y + 24., MINT);
        self.rect([x + 16., y + 43., width - 32., 1.], 0., LINE);
        let stamp = match runner.status {
            Status::Dnf => label!("DNF"),
            Status::Out => label!("OUT"),
            Status::Away => label!("OFFLINE"),
            Status::Winner => label!("WINNER"),
            Status::Ready => label!("READY"),
            Status::Finished => label!("{}", row_time(runner.ticks)),
            Status::Running if runner.gate == 0 => label!("LIVE"),
            Status::Running => {
                let leader = group
                    .rows
                    .iter()
                    .filter(|v| v.gate == runner.gate && v.status == Status::Running)
                    .map(|v| v.ticks)
                    .min()
                    .unwrap_or(runner.ticks);
                let d = u64::from(runner.ticks.saturating_sub(leader)) * ns / 1_000_000;
                label!("S{}  +{}.{:03}", runner.gate, d / 1000, d % 1000)
            }
        };
        let place = label!("{rank}");
        self.text(Time, &place, x + 16., y + 64., PAPER);
        self.text(
            Body,
            &label!("/ {count}"),
            x + 22. + self.width(Time, &place),
            y + 66.,
            SUB,
        );
        self.right(
            Body,
            &stamp,
            x + width - 16.,
            y + 64.,
            if stamp.contains('+') && !stamp.ends_with("+0.000") {
                SAND
            } else {
                MINT
            },
        );
        let auth = if group.eligible { "RANKED" } else { "UNRANKED" };
        self.text(Small, auth, x + 16., y + 87., SUB);
        self.right(
            Small,
            &label!("{}", row_time(me.elapsed)),
            x + width - 16.,
            y + 87.,
            SUB,
        );
        for at in 0..num {
            let i = if at == 3 && rank > 4 { rank - 1 } else { at };
            let p = &group.rows[i];
            let line = y + 117. + at as f32 * 27.;
            let mine = target == p.user;
            if mine {
                self.rect(
                    [x + 9., line - 12., width - 18., 24.],
                    4.,
                    [37, 85, 87, 190],
                );
            }
            self.text(Body, &label!("{:02}", i + 1), x + 16., line, color(i));
            self.text(
                Body,
                self.fit(Body, &p.name, width - 154.),
                x + 50.,
                line,
                if mine { MINT } else { PAPER },
            );
            let t = match p.status {
                Status::Out => label!("OUT"),
                Status::Dnf => label!("DNF"),
                Status::Away => label!("AWAY"),
                _ if p.ticks > 0 => label!("{}", row_time(p.ticks)),
                _ => label!("#{}", p.user),
            };
            self.right(Mono, self.fit(Mono, &t, 94.), x + width - 16., line, SUB);
        }
    }
}
