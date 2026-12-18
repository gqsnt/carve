//! Map interaction tools. A selection is a command impulse. Fire is held.
//! Both survive command redundancy, prediction and the lossless CIN codec.
use crate::{TickRate, UserCmd, buttons};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[repr(u8)]
pub enum Weapon {
    #[default]
    Empty = 0,
    Knife = 1,
    Glock = 2,
    Usp = 3,
    Scout = 4,
}

impl Weapon {
    pub const fn wire_id(self) -> u8 {
        self as u8
    }

    pub const fn from_wire_id(raw: u8) -> Option<Self> {
        match raw {
            0 => Some(Self::Empty),
            1 => Some(Self::Knife),
            2 => Some(Self::Glock),
            3 => Some(Self::Usp),
            4 => Some(Self::Scout),
            _ => None,
        }
    }

    pub const ALL: [Self; 5] = [
        Self::Empty,
        Self::Knife,
        Self::Glock,
        Self::Usp,
        Self::Scout,
    ];

    pub const fn label(self) -> &'static str {
        match self {
            Self::Empty => "EMPTY",
            Self::Knife => "KNIFE",
            Self::Glock => "GLOCK",
            Self::Usp => "USP",
            Self::Scout => "SCOUT",
        }
    }

    pub const fn range(self) -> f32 {
        match self {
            Self::Empty => 0.,
            Self::Knife => 64.,
            _ => 4096.,
        }
    }

    pub fn speed(self, run_speed: f32, equalize: bool) -> f32 {
        if equalize || matches!(self, Self::Empty | Self::Scout) {
            run_speed
        } else {
            run_speed.min(250.)
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum Equip {
    Drop = 1,
    Knife = 2,
    Glock = 3,
    Usp = 4,
    Scout = 5,
    Secondary = 6,
    Last = 7,
}

impl Equip {
    // These are command impulses (zero means no change), distinct from Weapon IDs.
    const fn wire_id(self) -> u8 {
        self as u8
    }

    const fn from_wire_id(raw: u8) -> Option<Self> {
        match raw {
            1 => Some(Self::Drop),
            2 => Some(Self::Knife),
            3 => Some(Self::Glock),
            4 => Some(Self::Usp),
            5 => Some(Self::Scout),
            6 => Some(Self::Secondary),
            7 => Some(Self::Last),
            _ => None,
        }
    }

    pub fn parse(command: &str) -> Option<Self> {
        Some(match command {
            "drop" => Self::Drop,
            "knife" | "slot3" => Self::Knife,
            "glock" => Self::Glock,
            "usp" => Self::Usp,
            "scout" | "slot1" => Self::Scout,
            "slot2" => Self::Secondary,
            "lastinv" => Self::Last,
            _ => return None,
        })
    }

    pub const fn bind(self) -> &'static str {
        match self {
            Self::Drop => "drop",
            Self::Knife => "slot3",
            Self::Glock => "glock",
            Self::Usp => "usp",
            Self::Scout => "slot1",
            Self::Secondary => "slot2",
            Self::Last => "lastinv",
        }
    }

    pub const fn bits(self) -> u32 {
        (self.wire_id() as u32) << buttons::EQUIP_SHIFT
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Equipment {
    pub active: Weapon,
    previous: Weapon,
    usp: bool,
    remaining: u8,
}

impl Equipment {
    pub fn holding(active: Weapon) -> Self {
        Self {
            active,
            usp: active == Weapon::Usp,
            ..Self::default()
        }
    }

    pub(crate) fn update(&mut self, cmd: UserCmd, rate: TickRate) -> Weapon {
        let selection = (cmd.buttons & buttons::EQUIP) >> buttons::EQUIP_SHIFT;
        let next = match Equip::from_wire_id(selection as u8) {
            None => self.active,
            Some(Equip::Drop) => Weapon::Empty,
            Some(Equip::Knife) => Weapon::Knife,
            Some(Equip::Glock) => Weapon::Glock,
            Some(Equip::Usp) => Weapon::Usp,
            Some(Equip::Scout) => Weapon::Scout,
            Some(Equip::Secondary) => {
                if self.usp {
                    Weapon::Usp
                } else {
                    Weapon::Glock
                }
            }
            Some(Equip::Last) => self.previous,
        };
        if next != self.active {
            self.previous = self.active;
            self.active = next;
            match next {
                Weapon::Glock => self.usp = false,
                Weapon::Usp => self.usp = true,
                _ => {}
            }
        }
        // Switching never clears a cooldown.
        self.remaining = self.remaining.saturating_sub(1);
        if self.remaining != 0 || !cmd.held(buttons::ATTACK) {
            return Weapon::Empty;
        }
        let seconds = match self.active {
            Weapon::Empty => return Weapon::Empty,
            Weapon::Knife => 0.4,
            Weapon::Glock | Weapon::Usp => 0.15,
            Weapon::Scout => 1.25,
        };
        self.remaining = rate.ticks(seconds) as u8;
        self.active
    }

    pub(crate) fn bits(self) -> u32 {
        u32::from(self.active.wire_id())
            | (u32::from(self.previous.wire_id()) << 3)
            | (u32::from(self.usp) << 6)
            | (u32::from(self.remaining) << 7)
    }

    pub(crate) fn from_bits(bits: u32) -> Option<Self> {
        if bits >> 7 > 160 {
            return None;
        }
        Some(Self {
            active: Weapon::from_wire_id((bits & 7) as u8)?,
            previous: Weapon::from_wire_id(((bits >> 3) & 7) as u8)?,
            usp: bits & 64 != 0,
            remaining: (bits >> 7) as u8,
        })
    }
}
