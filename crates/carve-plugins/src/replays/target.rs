use super::*;

/// A board selector, independent of how the resulting replay is presented.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReplayTarget {
    Wr,
    Pr,
    Rank(u32),
    Group(u8),
    Next,
    Saved(u8),
    Off,
    /// A record opened directly through the archive, outside board selection.
    Archive,
}

impl ReplayTarget {
    pub fn parse(token: &str) -> Option<Self> {
        Some(match token.as_bytes() {
            b"1" => Self::Wr,
            [b's' | b'S', n @ b'1'..=b'3'] => Self::Saved(n - b'0'),
            [b'g' | b'G', n @ b'1'..=b'6'] => Self::Group(n - b'0'),
            [b'#', digits @ ..] if digits.iter().all(u8::is_ascii_digit) => {
                let rank = token[1..].parse().ok()?;
                (1..=1_000_000)
                    .contains(&rank)
                    .then_some(Self::Rank(rank))?
            }
            _ if token.eq_ignore_ascii_case("wr") => Self::Wr,
            _ if token.eq_ignore_ascii_case("pr") => Self::Pr,
            _ if token.eq_ignore_ascii_case("next") => Self::Next,
            _ if ["off", "none", "stop"]
                .iter()
                .any(|s| token.eq_ignore_ascii_case(s)) =>
            {
                Self::Off
            }
            _ => return None,
        })
    }

    fn cutoff(group: u8, total: usize) -> Result<usize> {
        ensure!(total > 0, "No runs on this board");
        let percent = [0, 1, 5, 15, 30, 50, 100]
            .get(usize::from(group))
            .context("invalid group")?;
        // Exact ceiling, without floating-point rounding at integer boundaries.
        Ok((total as u128 * *percent as u128).div_ceil(100) as usize)
    }

    /// The last row is tried first. Only Next has alternate candidates.
    pub(super) fn resolve(self, db: &dyn BoardReader, r: &Runner) -> Result<Vec<Record>> {
        self.resolve_for(db, r.board, r.id)
    }

    pub(super) fn resolve_for(
        self,
        db: &dyn BoardReader,
        board: Board,
        viewer: carve_db::AccountId,
    ) -> Result<Vec<Record>> {
        let rank = match self {
            Self::Wr => 1,
            Self::Rank(n) => n as usize,
            Self::Group(g) => Self::cutoff(g, db.rank(board, viewer)?.total)?,
            Self::Pr | Self::Next => {
                let (rank, pr) = db.rank(board, viewer)?.personal.context("Set a PR first")?;
                if self == Self::Pr {
                    return Ok(vec![pr]);
                }
                ensure!(rank > 1, "Already first");
                let count = (rank - 1).min(3);
                let mut rows = db.top(board, rank - 1 - count, count)?;
                rows.retain(|v| v.run.elapsed_ns < pr.run.elapsed_ns);
                ensure!(!rows.is_empty(), "No faster PR within three ranks");
                return Ok(rows);
            }
            Self::Saved(_) | Self::Archive | Self::Off => bail!("no replay selected"),
        };
        let rows = db.top(board, rank - 1, 1)?;
        ensure!(!rows.is_empty(), "No run at rank #{rank}");
        Ok(rows)
    }
}

impl fmt::Display for ReplayTarget {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Wr => f.write_str("WR"),
            Self::Pr => f.write_str("PR"),
            Self::Rank(n) => write!(f, "#{n}"),
            Self::Group(g) => write!(f, "G{g}"),
            Self::Next => f.write_str("NEXT"),
            Self::Saved(n) => write!(f, "s{n}"),
            Self::Archive => f.write_str("replay"),
            Self::Off => f.write_str("OFF"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::ReplayTarget::*;
    use super::*;
    #[test]
    fn selectors_are_bounded_and_round_trip() {
        for (text, target) in [
            ("1", Wr),
            ("S1", Saved(1)),
            ("s3", Saved(3)),
            ("Wr", Wr),
            ("pR", Pr),
            ("#1", Rank(1)),
            ("#1000000", Rank(1_000_000)),
            ("nEXt", Next),
            ("NONE", Off),
            ("Stop", Off),
            ("off", Off),
        ] {
            assert_eq!(ReplayTarget::parse(text), Some(target));
            assert_eq!(ReplayTarget::parse(&target.to_string()), Some(target));
        }
        for bad in [
            "pb",
            "rival",
            "2",
            "#",
            "#0",
            "#+2",
            "#-1",
            "#1000001",
            "#4294967296",
            "s0",
            "S4",
            "s01",
            "g0",
            "G7",
            "g01",
            "pr wr",
        ] {
            assert_eq!(ReplayTarget::parse(bad), None, "{bad}");
        }
    }

    #[test]
    fn group_cutoffs_round_up() -> Result<()> {
        for (size, expected) in [
            (1, [1; 6]),
            (5, [1, 1, 1, 2, 3, 5]),
            (20, [1, 1, 3, 6, 10, 20]),
            (100, [1, 5, 15, 30, 50, 100]),
        ] {
            for (g, rank) in (1..=6).zip(expected) {
                assert_eq!(ReplayTarget::parse(&format!("G{g}")), Some(Group(g)));
                assert_eq!(ReplayTarget::cutoff(g, size)?, rank);
            }
        }
        assert!(ReplayTarget::cutoff(1, 0).is_err());
        Ok(())
    }
}
