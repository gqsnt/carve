use super::*;

#[derive(Default, Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Sight {
    #[default]
    Dot,
    Cross,
    Both,
    Off,
}

#[derive(Default, Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Tint {
    #[default]
    Mint,
    White,
    Sky,
    Gold,
    Coral,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct Reticle {
    pub style: Sight,
    pub size: u8,
    pub gap: u8,
    pub thickness: u8,
    pub opacity: u8,
    pub color: Tint,
    pub outline: bool,
}
impl Default for Reticle {
    fn default() -> Self {
        Self {
            style: Sight::Dot,
            size: 4,
            gap: 3,
            thickness: 2,
            opacity: 100,
            color: Tint::Mint,
            outline: true,
        }
    }
}
impl Reticle {
    pub(super) fn valid(self) -> bool {
        (1..=24).contains(&self.size)
            && self.gap <= 24
            && (1..=8).contains(&self.thickness)
            && self.opacity <= 100
    }
}

#[derive(Default, Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Height {
    Compact,
    #[default]
    Normal,
    Expanded,
}
impl Height {
    pub fn next(self) -> Self {
        match self {
            Self::Compact => Self::Normal,
            Self::Normal => Self::Expanded,
            Self::Expanded => Self::Compact,
        }
    }
}
