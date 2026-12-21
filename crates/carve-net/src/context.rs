//! Reliable course context. Each field is [tag: u8, byte length: u16 LE,
//! value]. A new generation replaces the complete card, including omissions.
//! Unknown tags are skipped without interpreting or allocating their payload.
use super::TimerTone;
use super::{
    Name, Text,
    codec::{Buffer, Reader},
    reliable::Key,
    valid_stem,
};
use carve_sim::Style;
use std::sync::Arc;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct VoteOption {
    pub label: arrayvec::ArrayString<48>,
    pub votes: u16,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MapVote {
    pub extend: bool,
    pub seconds_left: u8,
    pub my_vote: u8,
    pub count: u8,
    pub options: [VoteOption; 5],
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct CourseContext {
    pub map: Text,
    pub tier: Option<u8>,
    pub track: u16,
    pub style: Style,
    pub interval_ns: u32,
    pub max_velocity: f32,
    pub wr_ns: Option<u64>,
    pub holder: Option<Name>,
    pub pb_ns: Option<u64>,
    pub rank: Option<(u32, u32)>,
    pub stage: u16,
    pub stage_wr_ns: Option<u64>,
    pub stage_pb_ns: Option<u64>,
    pub spectators: u16,
    pub prespeed_limit: Option<f32>,
    pub finish: Option<TimerTone>,
    pub rank_gain: Option<i32>,
    pub invalid_prespeed: bool,
    pub historical: bool,
    pub vote: Option<MapVote>,
}

const LIMIT: usize = Key::Context.cap();
impl CourseContext {
    fn valid(&self) -> bool {
        valid_stem(&self.map)
            && self.tier.is_none_or(|t| (1..=8).contains(&t))
            && (1..=1_000_000_000).contains(&self.interval_ns)
            && (1.0..=1e7).contains(&self.max_velocity)
            && self.prespeed_limit.is_none_or(|v| v > 0. && v <= 1e6)
            && self.holder.is_none_or(|v| {
                self.wr_ns.is_some() && !v.trim().is_empty() && !v.chars().any(char::is_control)
            })
            && self
                .rank
                .is_none_or(|(place, count)| self.pb_ns.is_some() && (1..=count).contains(&place))
            && (self.stage > 0 || (self.stage_wr_ns.is_none() && self.stage_pb_ns.is_none()))
            && [self.wr_ns, self.pb_ns, self.stage_wr_ns, self.stage_pb_ns]
                .into_iter()
                .flatten()
                .all(|t| t > 0)
            && self.vote.is_none_or(|v| {
                let n = usize::from(v.count);
                (2..=5).contains(&n)
                    && v.my_vote <= v.count
                    && v.options[..n].iter().all(|o| {
                        !o.label.trim().is_empty() && !o.label.chars().any(char::is_control)
                    })
                    && v.options[n..]
                        .iter()
                        .all(|o| o.label.is_empty() && o.votes == 0)
            })
    }
    pub fn encode(&self) -> Option<Arc<[u8]>> {
        self.valid().then_some(())?;
        let mut b = Buffer::<LIMIT>::default();
        let mut put = |tag: u8, bytes: &[u8]| {
            b.u8(tag)?;
            b.u16(bytes.len().try_into().ok()?)?;
            b.bytes(bytes)
        };
        put(1, self.map.as_bytes())?;
        if let Some(t) = self.tier {
            put(2, &[t])?;
        }
        put(3, &self.track.to_le_bytes())?;
        put(4, &[self.style.wire_id()])?;
        put(5, &self.interval_ns.to_le_bytes())?;
        put(6, &self.max_velocity.to_le_bytes())?;
        if let Some(t) = self.wr_ns {
            put(7, &t.to_le_bytes())?;
        }
        if let Some(name) = self.holder {
            put(8, name.as_bytes())?;
        }
        if let Some(t) = self.pb_ns {
            put(9, &t.to_le_bytes())?;
        }
        if let Some((place, count)) = self.rank {
            put(
                10,
                [place.to_le_bytes(), count.to_le_bytes()].as_flattened(),
            )?;
        }
        if self.stage > 0 {
            put(11, &self.stage.to_le_bytes())?;
        }
        if let Some(t) = self.stage_wr_ns {
            put(12, &t.to_le_bytes())?;
        }
        if let Some(t) = self.stage_pb_ns {
            put(13, &t.to_le_bytes())?;
        }
        if self.spectators > 0 {
            put(14, &self.spectators.to_le_bytes())?;
        }
        if let Some(v) = self.prespeed_limit {
            put(15, &v.to_le_bytes())?;
        }
        if let Some(t) = self.finish {
            put(16, &[t as u8])?;
        }
        if let Some(gain) = self.rank_gain {
            put(17, &gain.to_le_bytes())?;
        }
        if self.invalid_prespeed {
            put(18, &[])?;
        }
        if self.historical {
            put(19, &[])?;
        }
        if let Some(v) = self.vote {
            let mut vb = Buffer::<320>::default();
            vb.u8(u8::from(v.extend))?;
            vb.u8(v.seconds_left)?;
            vb.u8(v.my_vote)?;
            vb.u8(v.count)?;
            for opt in &v.options[..usize::from(v.count)] {
                vb.u16(opt.votes)?;
                vb.string(&opt.label)?;
            }
            put(20, &vb.0)?;
        }
        Some(b.0.as_slice().into())
    }
    pub fn decode(bytes: &[u8]) -> Option<Self> {
        (bytes.len() <= LIMIT).then_some(())?;
        let mut x = Self::default();
        let mut seen = 0u32;
        let mut r = Reader(bytes);
        while !r.0.is_empty() {
            let tag = r.u8()?;
            let len = usize::from(r.u16()?);
            let data = r.take(len)?;
            if !(1..=20).contains(&tag) {
                continue;
            }
            let bit = 1 << tag;
            (seen & bit == 0).then_some(())?;
            seen |= bit;
            let mut field = Reader(data);
            fn text(s: &[u8]) -> Option<&str> {
                std::str::from_utf8(s).ok()
            }
            match tag {
                1 => x.map = Text::from(text(field.take(len)?)?).ok()?,
                2 => x.tier = Some(field.u8()?),
                3 => x.track = field.u16()?,
                4 => x.style = Style::from_wire_id(field.u8()?)?,
                5 => x.interval_ns = field.u32()?,
                6 => x.max_velocity = f32::from_bits(field.u32()?),
                7 => x.wr_ns = Some(field.u64()?),
                8 => x.holder = Some(Name::from(text(field.take(len)?)?).ok()?),
                9 => x.pb_ns = Some(field.u64()?),
                10 => x.rank = Some((field.u32()?, field.u32()?)),
                11 => x.stage = field.u16()?,
                12 => x.stage_wr_ns = Some(field.u64()?),
                13 => x.stage_pb_ns = Some(field.u64()?),
                14 => x.spectators = field.u16()?,
                15 => x.prespeed_limit = Some(f32::from_bits(field.u32()?)),
                16 => x.finish = TimerTone::decode(field.u8()?),
                17 => x.rank_gain = Some(field.u32()? as i32),
                18 => x.invalid_prespeed = true,
                19 => x.historical = true,
                20 => {
                    let extend = field.flag()?;
                    let seconds_left = field.u8()?;
                    let my_vote = field.u8()?;
                    let count = field.u8()?;
                    if !(2..=5).contains(&count) {
                        return None;
                    }
                    let mut options = [VoteOption::default(); 5];
                    for opt in &mut options[..usize::from(count)] {
                        opt.votes = field.u16()?;
                        opt.label = field.string()?;
                    }
                    x.vote = Some(MapVote {
                        extend,
                        seconds_left,
                        my_vote,
                        count,
                        options,
                    });
                }
                _ => return None,
            }
            field.0.is_empty().then_some(())?;
        }
        // The sender always supplies the board identity and rules. Reject
        // a truncated lane rather than silently inventing Main or Normal.
        const REQUIRED: u32 = (1 << 1) | (1 << 3) | (1 << 4) | (1 << 5) | (1 << 6);
        (seen & REQUIRED == REQUIRED && x.valid()).then_some(x)
    }
}
