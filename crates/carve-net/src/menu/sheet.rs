//! CRV18 structured tables. Reuse the bounded row codec, with a separate
//! action grammar. No command strings, account or record ids come back
//! from a client. The authority resolves a row inside its own snapshot.
use super::*;
use carve_sim::Style;

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct Selector {
    pub track: u16,
    pub stage: u16,
    pub style: Style,
}
impl Selector {
    fn write<const N: usize>(self, b: &mut Buffer<N>) -> Option<()> {
        b.u16(self.track)?;
        b.u16(self.stage)?;
        b.u8(self.style as u8)
    }
    fn read(r: &mut Reader<'_>) -> Option<Self> {
        Some(Self {
            track: r.u16()?,
            stage: r.u16()?,
            style: *Style::ALL.get(usize::from(r.u8()?))?,
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Sheet {
    pub table: Menu,
    pub columns: [Column; 2],
    pub board: Selector,
    pub stages: u16,
    pub bonuses: ArrayVec<u16, 128>,
    /// Full stems for maps that would be truncated by a display cell.
    pub maps: ArrayVec<Text, ROWS>,
}
impl std::ops::Deref for Sheet {
    type Target = Menu;
    fn deref(&self) -> &Menu {
        &self.table
    }
}

impl Sheet {
    pub fn new(table: Menu, board: Selector) -> Self {
        let detail = match table.kind {
            Kind::Records => Column::Time,
            Kind::Styles | Kind::Maps | Kind::Unfinished | Kind::RoomMaps => Column::Badge,
            _ => Column::Text,
        };
        Self {
            table,
            board,
            columns: [Column::Text, detail],
            stages: 0,
            bonuses: ArrayVec::new(),
            maps: ArrayVec::new(),
        }
    }
    fn valid(&self) -> bool {
        self.generation != 0
            && (1..=self.pages).contains(&self.page)
            && self.bonuses.iter().all(|n| *n != 0)
            && self.bonuses.windows(2).all(|a| a[0] < a[1])
            && self.maps.iter().all(|v| valid_stem(v))
            && if self.is_maps() {
                self.maps.len() == self.rows.len()
            } else {
                self.maps.is_empty()
            }
    }
    pub fn is_maps(&self) -> bool {
        matches!(self.kind, Kind::Maps | Kind::Unfinished | Kind::RoomMaps)
    }
    pub fn accepts(&self, ask: Ask) -> bool {
        use Choice::*;
        self.generation == ask.generation
            && match ask.choice {
                Pick(i) => usize::from(i) < self.rows.len(),
                Watch(i) | Race(i) => {
                    self.kind == Kind::Records && usize::from(i) < self.rows.len()
                }
                Previous => self.page > 1,
                Next => self.page < self.pages,
                Board(_) => self.kind == Kind::Records,
                Close | Alternate => true,
            }
    }
    pub fn ask(&self, choice: Choice) -> Ask {
        Ask {
            generation: self.generation,
            choice,
        }
    }
    pub fn encode(&self) -> Option<Arc<[u8]>> {
        self.valid().then_some(())?;
        let mut b = Buffer::<{ reliable::Key::Sheet.cap() }>::default();
        b.u8(1)?;
        self.board.write(&mut b)?;
        b.u16(self.stages)?;
        b.u8(self.bonuses.len() as u8)?;
        for &track in &self.bonuses {
            b.u16(track)?;
        }
        b.u8(self.maps.len() as u8)?;
        for map in &self.maps {
            b.string(map)?;
        }
        for col in self.columns {
            b.u8(col as u8)?;
        }
        b.bytes(&self.table.encode()?)?;
        Some(b.0.as_slice().into())
    }
    pub fn decode(bytes: &[u8]) -> Option<Self> {
        let mut r = Reader(bytes);
        if bytes.len() > reliable::Key::Sheet.cap() || r.u8()? != 1 {
            return None;
        }
        let board = Selector::read(&mut r)?;
        let stages = r.u16()?;
        let mut bonuses = ArrayVec::new();
        for _ in 0..r.u8()? {
            bonuses.try_push(r.u16()?).ok()?;
        }
        let mut maps = ArrayVec::new();
        for _ in 0..r.u8()? {
            maps.try_push(r.string()?).ok()?;
        }
        let columns = [Column::decode(r.u8()?), Column::decode(r.u8()?)];
        let sheet = Self {
            table: Menu::decode(r.0)?,
            columns,
            board,
            stages,
            bonuses,
            maps,
        };
        sheet.valid().then_some(sheet)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Choice {
    Pick(u8),
    Watch(u8),
    Race(u8),
    Previous,
    Next,
    Alternate,
    Close,
    Board(Selector),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Ask {
    pub generation: u32,
    pub choice: Choice,
}
impl Ask {
    pub fn encode(self) -> Option<Arc<[u8]>> {
        use Choice::*;
        let mut b = Buffer::<{ reliable::Key::Ask.cap() }>::default();
        if self.generation == 0 {
            return None;
        }
        b.u32(self.generation)?;
        match self.choice {
            Pick(i) | Watch(i) | Race(i) => {
                if usize::from(i) >= ROWS {
                    return None;
                }
                b.u8(match self.choice {
                    Pick(_) => 1,
                    Watch(_) => 2,
                    _ => 3,
                })?;
                b.u8(i)?;
            }
            Previous => b.u8(4)?,
            Next => b.u8(5)?,
            Alternate => b.u8(6)?,
            Close => b.u8(7)?,
            Board(s) => {
                b.u8(8)?;
                s.write(&mut b)?;
            }
        }
        Some(b.0.as_slice().into())
    }
    pub fn decode(bytes: &[u8]) -> Option<Self> {
        let mut r = Reader(bytes);
        let generation = r.u32()?;
        let choice = match r.u8()? {
            op @ 1..=3 => {
                let i = r.u8()?;
                if usize::from(i) >= ROWS {
                    return None;
                }
                match op {
                    1 => Choice::Pick(i),
                    2 => Choice::Watch(i),
                    _ => Choice::Race(i),
                }
            }
            4 => Choice::Previous,
            5 => Choice::Next,
            6 => Choice::Alternate,
            7 => Choice::Close,
            8 => Choice::Board(Selector::read(&mut r)?),
            _ => return None,
        };
        (generation != 0 && r.0.is_empty()).then_some(Self { generation, choice })
    }
}
impl TryFrom<Selection> for Ask {
    type Error = &'static str;
    fn try_from(value: Selection) -> Result<Self, Self::Error> {
        let choice = match value.digit {
            1..=5 => Choice::Pick(value.digit - 1),
            6 => Choice::Alternate,
            7 => Choice::Previous,
            8 => Choice::Next,
            9 => Choice::Close,
            _ => return Err("invalid selection"),
        };
        Ok(Self {
            generation: value.generation,
            choice,
        })
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn bounded_sheets_and_typed_asks() {
        for kind in [
            Kind::Records,
            Kind::Maps,
            Kind::Styles,
            Kind::Extension,
            Kind::Ssj,
            Kind::Saves,
            Kind::Unfinished,
            Kind::RoomMaps,
        ] {
            let row = Row {
                label: Name::from("Field").unwrap(),
                detail: Name::from("Result").unwrap(),
            };
            let mut s = Sheet::new(
                Menu {
                    generation: 17,
                    kind,
                    page: 1,
                    pages: 2,
                    rows: [row; ROWS].into(),
                },
                Selector::default(),
            );
            if s.is_maps() {
                s.maps = [Text::from("bhop_a").unwrap(); ROWS].into();
            }
            s.bonuses.push(3);
            let bytes = s.encode().unwrap();
            assert_eq!(Sheet::decode(&bytes), Some(s.clone()));
            for n in 0..bytes.len() {
                assert!(Sheet::decode(&bytes[..n]).is_none());
            }
            for choice in [
                Choice::Pick(4),
                Choice::Watch(2),
                Choice::Race(1),
                Choice::Next,
                Choice::Close,
                Choice::Board(s.board),
            ] {
                let ask = s.ask(choice);
                let bytes = ask.encode().unwrap();
                assert_eq!(Ask::decode(&bytes), Some(ask));
                for n in 0..bytes.len() {
                    assert!(Ask::decode(&bytes[..n]).is_none());
                }
                assert!(!s.accepts(Ask {
                    generation: 18,
                    ..ask
                }));
            }
            assert!(s.ask(Choice::Pick(5)).encode().is_none());
            assert!(!s.accepts(s.ask(Choice::Previous)));
        }
    }
}
