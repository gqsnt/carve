//! Locally authored courses. Both the filename stem and the BSP directory
//! must agree. Installing a different revision never selects stale zones.
macro_rules! courses {
    (@file $stem:literal) => { $stem };
    (@file $stem:literal, $alias:literal) => { $alias };
    ($($stem:literal => $id:literal $(as $alias:literal)?),+ $(,)?) => {
        pub(super) const COURSES: &[(&str, u32, &str)] = &[
            $(($stem, $id, include_str!(concat!("../../courses/", courses!(@file $stem $(, $alias)?), ".zones")))),+
        ];
    };
}

courses! {
    "bhop_1st" => 0x09d4fb1e,
    "bhop_alos" => 0xb1409ecb,
    "bhop_arcane_v1" => 0xbbc08ef9,
    "bhop_badges" => 0xa8819768,
    "bhop_eazy_v2" => 0xec36e9ce,
    "bhop_frankerz_999xl_extreme" => 0xaba7c9e3,
    "bhop_impecible" => 0x83e7d06b,
    "bhop_kuusipuu" => 0x10731f25,
    "bhop_lanternhalls" => 0x272fb784,
    "bhop_lego2" => 0xa5caf7be,
    "bhop_mampu_v2" => 0x76a54406,
    "bhop_matans" => 0xffe35f8a,
    "bhop_metra2" => 0x205f296f,
    "bhop_monster_jam" => 0x811ea36b,
    "bhop_monster_jam_fixd" => 0x27b8c675 as "bhop_monster_jam",
    "bhop_nevercu" => 0xb542227f,
    "bhop_octagon" => 0xcac91f69,
    "bhop_space_lego" => 0xdf4b8a25,
    "bhop_strvfe02" => 0x173504bf,
}

pub(super) fn profile(name: &str, directory: u32) -> Option<&'static str> {
    COURSES.iter().find_map(|&(stem, id, data)| {
        (directory == id && name.eq_ignore_ascii_case(stem)).then_some(data)
    })
}
