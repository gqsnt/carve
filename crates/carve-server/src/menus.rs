use super::*;
use carve_net::{
    Name,
    menu::{Kind, Menu, ROWS, Row, Selection},
};
use carve_sim::Style;
use std::fmt::Write;

pub(super) struct Open {
    pub spec: Menu,
    board: carve_db::Board,
}
impl Session {
    pub fn menu(&self) -> Option<&Menu> {
        self.open.as_ref().map(|m| &m.spec)
    }
    pub(super) fn dismiss(&mut self) {
        if self.open.take().is_some() {
            self.menu_epoch = self.menu_epoch.wrapping_add(1).max(1);
        }
    }
}
impl Server {
    pub(super) fn menu_command(&mut self, id: usize, cmd: &str) -> Result<bool> {
        let word = cmd.trim().trim_start_matches(['!', '/']);
        let word = word.strip_prefix("sm_").unwrap_or(word);
        let kind = if ["style", "styles"]
            .iter()
            .any(|k| word.eq_ignore_ascii_case(k))
        {
            Kind::Styles
        } else if self.host.setup().features.zones
            && ["wr", "top", "maptop"]
                .iter()
                .any(|k| word.eq_ignore_ascii_case(k))
        {
            Kind::Records
        } else {
            return Ok(false);
        };
        self.open_menu(id, kind, 1)?;
        Ok(true)
    }
    fn open_menu(&mut self, id: usize, kind: Kind, page: u16) -> Result<()> {
        let session = self.session(id).context("not connected")?;
        let board = session.runner.board();
        let viewer = session.runner.id;
        let generation = session.menu_epoch.wrapping_add(1).max(1);
        let mut rows = arrayvec::ArrayVec::new();
        let offset = usize::from(page.saturating_sub(1)) * ROWS;
        let total = match kind {
            Kind::Records => {
                let db = self.host.storage();
                let total = db.rank(board, viewer)?.total;
                for record in db.top(board, offset, ROWS)? {
                    let mut detail = Name::new();
                    write!(
                        &mut detail,
                        "{}",
                        carve_plugins::Time(record.run.elapsed_ns)
                    )?;
                    rows.push(Row {
                        label: Name::from(&record.name)
                            .ok()
                            .context("invalid record label")?,
                        detail,
                    });
                }
                total
            }
            Kind::Styles => {
                for style in Style::ALL.into_iter().skip(offset).take(ROWS) {
                    let detail = if style == board.style { "Active" } else { "" };
                    rows.push(Row {
                        label: style.label().try_into()?,
                        detail: detail.try_into()?,
                    });
                }
                Style::ALL.len()
            }
        };
        let pages = u16::try_from(total.div_ceil(ROWS).max(1)).unwrap_or(u16::MAX);
        ensure!((1..=pages).contains(&page), "page unavailable");
        let s = self.session_mut(id).context("not connected")?;
        s.menu_epoch = generation;
        s.open = Some(Box::new(Open {
            spec: Menu {
                generation,
                kind,
                page,
                pages,
                rows,
            },
            board,
        }));
        Ok(())
    }
    pub fn select(&mut self, id: usize, selection: Selection) -> Result<()> {
        let s = self.session_mut(id).context("not connected")?;
        let open = s.open.as_ref().context("menu closed")?;
        let m = &open.spec;
        let digit = selection.digit;
        ensure!(
            m.generation == selection.generation
                && open.board == s.runner.board()
                && m.allows(digit),
            "stale or invalid menu choice"
        );
        let (page, kind) = (m.page, m.kind);
        if matches!(digit, 7 | 8) {
            return self.open_menu(id, kind, if digit == 7 { page - 1 } else { page + 1 });
        }
        let row = m.rows.get(usize::from(digit - 1)).copied();
        s.dismiss();
        if digit == 9 {
            return Ok(());
        }
        if kind == Kind::Styles {
            let i = if digit == 6 {
                0
            } else {
                usize::from(page - 1) * ROWS + usize::from(digit - 1)
            };
            let style = Style::ALL.get(i).context("missing style")?;
            self.command(id, &format!("!style {}", style.label()))
        } else if digit == 6 {
            self.command(id, "!pr")
        } else {
            let row = row.context("missing result")?;
            let rank = usize::from(page - 1) * ROWS + usize::from(digit);
            s.runner
                .notice(format_args!("#{rank}  •  {}  •  {}", row.label, row.detail));
            Ok(())
        }
    }
}
