//! Keep identity independent of the two-second lifetime of a score page.
use carve_net::{MAX_RUNNERS, Name, Scoreboard, SessionId, world::Personal};
use std::collections::VecDeque;

#[derive(Default)]
pub(super) struct Names {
    entries: VecDeque<(SessionId, Name)>,
    last: Option<(u32, u32, u8)>,
    restore: Option<u8>,
}

impl Names {
    pub fn new() -> Self {
        Self {
            entries: VecDeque::with_capacity(MAX_RUNNERS),
            ..Self::default()
        }
    }

    pub fn get(&self, id: SessionId) -> Option<&str> {
        self.entries
            .iter()
            .rev()
            .find(|r| r.0 == id)
            .map(|r| r.1.as_str())
    }

    fn remember(&mut self, id: SessionId, name: Name) {
        if let Some(i) = self.entries.iter().position(|r| r.0 == id) {
            self.entries.remove(i);
        } else if self.entries.len() == MAX_RUNNERS {
            self.entries.pop_front();
        }
        self.entries.push_back((id, name));
    }

    // Only search for an unseen focus while Tab is closed. Advance on
    // complete page generations and give the viewer their page back.
    pub fn observe(
        &mut self,
        board: Option<&Scoreboard>,
        party: Option<&Personal>,
        focus: Option<SessionId>,
        tab: bool,
    ) -> Option<u8> {
        if let Some(p) = party {
            for member in &p.party {
                if self.get(member.session) != Some(member.name.as_str()) {
                    self.remember(member.session, member.name);
                }
            }
        }
        if let Some(b) = board {
            let key = (b.world_epoch, b.tick, b.requested);
            if self.last != Some(key) {
                for row in b.slots.iter().flatten() {
                    self.remember(row.session, row.name);
                }
                self.last = Some(key);
            }
        }
        if tab || focus.is_none_or(|id| self.get(id).is_some()) {
            return self.restore.take();
        }
        let b = board.filter(|b| b.pages() > 1)?;
        self.restore.get_or_insert(b.requested);
        Some((b.page() + 1) % b.pages())
    }
}

#[test]
fn focus_across_500_players_survives_paging_and_party_changes() -> anyhow::Result<()> {
    let mut names = Names::new();
    let mut b = Scoreboard {
        total: 500,
        ..Default::default()
    };
    let focus = Some(SessionId(500));
    for page in 0..b.pages() {
        b.requested = page;
        for (i, slot) in b.slots.iter_mut().enumerate() {
            let n = usize::from(page) * carve_net::SCORE_PAGE + i + 1;
            *slot = if n > 500 {
                None
            } else {
                Some(carve_net::Standing::from_hud(
                    SessionId(n as u32),
                    format!("Runner {n}").as_str().try_into().unwrap(),
                    Default::default(),
                    Default::default(),
                    None,
                ))
            };
        }
        assert_eq!(
            names.observe(Some(&b), None, focus, false),
            Some((page + 1) % b.pages())
        );
    }
    assert_eq!(names.observe(None, None, focus, true), None);
    for id in [1, 2, 3, 4, 500] {
        assert_eq!(
            names.get(SessionId(id)),
            Some(format!("Runner {id}").as_str())
        );
    }
    assert_eq!(names.get(SessionId(501)), None);
    let mut personal = Personal::default();
    personal.party.push(carve_net::world::Member {
        session: SessionId(501),
        name: "Ångström".try_into()?,
        epoch: 1,
    });
    names.observe(None, Some(&personal), None, false);
    assert_eq!(names.get(SessionId(501)), Some("Ångström"));
    Ok(())
}
