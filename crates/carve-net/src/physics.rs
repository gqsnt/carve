//! CRV20 rules frame. Proof layout and revision bits are deliberately
//! absent here. Only the current portable simulation can be played live.
use super::codec::{Buffer, Reader};
use carve_sim::{Arithmetic, Body, Physics, SimRevision, TickRate};

const FORMAT: u8 = 1;
// revision, arithmetic, rate, body, five switches, twelve binary32 fields
const LENGTH: u16 = 2 + 3 + 5 + 12 * 4;

pub(super) fn write<const N: usize>(b: &mut Buffer<N>, p: Physics) -> Option<()> {
    (p.arithmetic == Arithmetic::Portable && p.revision == SimRevision::V2).then_some(())?;
    b.u8(FORMAT)?;
    b.u16(LENGTH)?;
    b.u16(p.revision.wire_id())?;
    b.u8(0)?; // portable arithmetic
    b.u8(p.rate.wire_id())?;
    b.u8(match p.body {
        Body::Standard => 0,
        Body::Css => 1,
    })?;
    for flag in [
        p.autobhop,
        p.jump_align,
        p.ramp_fix,
        p.equalize_weapon_speed,
        p.contact_offset,
    ] {
        b.u8(u8::from(flag))?;
    }
    for value in [
        p.gravity,
        p.air_accel,
        p.accel,
        p.friction,
        p.stop_speed,
        p.max_velocity,
        p.run_speed,
        p.jump_impulse,
        p.step_size,
        p.noclip_speed,
        p.noclip_accel,
        p.bunnyhop_cap.unwrap_or(0.),
    ] {
        b.u32(value.to_bits())?;
    }
    Some(())
}

pub(super) fn read(input: &mut Reader<'_>) -> Option<Physics> {
    (input.u8()? == FORMAT && input.u16()? == LENGTH).then_some(())?;
    let mut r = Reader(input.take(usize::from(LENGTH))?);
    let revision = SimRevision::from_wire_id(r.u16()?)?;
    (revision == SimRevision::V2 && r.u8()? == 0).then_some(())?;
    let rate = TickRate::from_wire_id(r.u8()?)?;
    let body = match r.u8()? {
        0 => Body::Standard,
        1 => Body::Css,
        _ => return None,
    };
    let autobhop = r.flag()?;
    let jump_align = r.flag()?;
    let ramp_fix = r.flag()?;
    let equalize_weapon_speed = r.flag()?;
    let contact_offset = r.flag()?;
    let mut scalar = |min, max| {
        let v = f32::from_bits(r.u32()?);
        (min..=max).contains(&v).then_some(v)
    };
    let p = Physics {
        revision,
        arithmetic: Arithmetic::Portable,
        rate,
        body,
        autobhop,
        jump_align,
        ramp_fix,
        equalize_weapon_speed,
        contact_offset,
        gravity: scalar(0., 1e5)?,
        air_accel: scalar(0., 1e5)?,
        accel: scalar(0., 1e5)?,
        friction: scalar(0., 1000.)?,
        stop_speed: scalar(0., 1e5)?,
        max_velocity: scalar(1., 1e7)?,
        run_speed: scalar(1., 1e5)?,
        jump_impulse: scalar(0., 1e5)?,
        step_size: scalar(0., 1000.)?,
        noclip_speed: scalar(0., 1000.)?,
        noclip_accel: scalar(0., 1000.)?,
        bunnyhop_cap: match scalar(0., 100.)? {
            0. => None,
            cap => Some(cap),
        },
    };
    r.0.is_empty().then_some(p)
}

#[test]
fn frame_bounds_revision_and_switches_are_independent_of_archived_physics() {
    for p in [Physics::BHOP, Physics::SURF, Physics::SDK] {
        let mut b = Buffer::<64>::default();
        write(&mut b, p).unwrap();
        assert_eq!(&b.0[..6], &[1, 58, 0, 2, 0, 0]);
        assert_eq!(b.0.len(), 61);
        assert_eq!(read(&mut Reader(&b.0)), Some(p));
        for n in 0..b.0.len() {
            assert!(read(&mut Reader(&b.0[..n])).is_none());
        }
        for i in 0..13 {
            let mut bad = b.0.clone();
            bad[i] = 255;
            assert!(read(&mut Reader(&bad)).is_none(), "offset {i}");
        }
        for len in [0, 51, 57, 59, u16::MAX] {
            let mut bad = b.0.clone();
            bad[1..3].copy_from_slice(&len.to_le_bytes());
            assert!(read(&mut Reader(&bad)).is_none());
        }
        for index in 0..12 {
            let mut bad = b.0.clone();
            let at = 13 + index * 4;
            bad[at..at + 4].copy_from_slice(&f32::NAN.to_le_bytes());
            assert!(read(&mut Reader(&bad)).is_none());
        }
    }
}
