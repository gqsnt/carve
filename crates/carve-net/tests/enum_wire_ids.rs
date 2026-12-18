//! CRV19, proof and store IDs are independent of CLI aliases and presentation order.
use carve_net::world::Phase as WorldPhase;
use carve_sim::{
    Mode, MoveMode, SimRevision, Style, TickRate, Weapon,
    game::{Phase, StartPolicy, ZoneKind},
};

// Literal fixtures instead of deriving the expected bytes from ALL or the enum.
// The exhaustive match makes adding a variant a deliberate format decision.
macro_rules! frozen {
    ($ty:ident, $raw:ty, $($variant:ident = $id:literal),+ $(,)?) => {{
        for raw in 0..=<$raw>::MAX {
            let decoded = $ty::from_wire_id(raw);
            let expected = match raw {
                $($id => Some($ty::$variant),)+
                _ => None,
            };
            assert_eq!(decoded, expected, "{} id {raw}", stringify!($ty));
            match decoded {
                $(Some($ty::$variant) => assert_eq!($ty::$variant.wire_id(), raw),)+
                None => {}
            }
        }
    }};
}

#[test]
fn enum_wire_ids() {
    frozen!(TickRate, u8, Source = 0, Hundred = 1, OneTwentyEight = 2);
    frozen!(Mode, u8, Surf = 0, Bhop = 1);
    frozen!(
        Style,
        u8,
        Normal = 0,
        Scroll = 1,
        Sideways = 2,
        HalfSideways = 3,
        WOnly = 4,
        LowGravity = 5
    );
    frozen!(MoveMode, u8, Walk = 0, Ladder = 1, Noclip = 2);
    frozen!(
        Weapon,
        u8,
        Empty = 0,
        Knife = 1,
        Glock = 2,
        Usp = 3,
        Scout = 4
    );
    frozen!(
        Phase,
        u8,
        Idle = 0,
        Ready = 1,
        Running = 2,
        Finished = 3,
        Practice = 4,
        Invalid = 5
    );
    frozen!(
        ZoneKind,
        u8,
        Start = 0,
        Finish = 1,
        Stage = 2,
        Checkpoint = 3,
        AutoBhop = 4,
        NoBhop = 5,
        AntiPrespeed = 6
    );
    frozen!(StartPolicy, u8, Ceiling = 0, SingleLaunchNoBhop = 1);
    frozen!(WorldPhase, u8, Prepare = 0, Commit = 1, Abort = 2);
    frozen!(SimRevision, u16, V1 = 1, V2 = 2);
    for code in 0..=u8::MAX {
        assert_eq!(ZoneKind::from_code(code), ZoneKind::from_wire_id(code));
    }
}
