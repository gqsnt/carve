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
    "bhop_bihopfun2" => 0xd89baaad,
    "bhop_blue_shade_fix" => 0x8c8c8ac2,
    "bhop_bubblegum" => 0xc0902028,
    "bhop_challenjour_v2" => 0xf971b1cc,
    "bhop_crutle2_css" => 0xb51b70d5,
    "bhop_desinda" => 0x88d304fd,
    "bhop_doh" => 0x39d06a70,
    "bhop_eazy_v2" => 0xec36e9ce,
    "bhop_exanimo" => 0x7a73c192,
    "bhop_exiled" => 0xe66ad79c,
    "bhop_fly_syzygy" => 0x3e01e881,
    "bhop_flydown" => 0xa9ad8c29,
    "bhop_frankerz_999xl_extreme" => 0xaba7c9e3,
    "bhop_fur" => 0xc0bdc8a0,
    "bhop_gamebox_css" => 0xe2aa719e,
    "bhop_glocktop3" => 0x9f874433,
    "bhop_gnite" => 0x6463c6b6,
    "bhop_impecible" => 0x83e7d06b,
    "bhop_kart" => 0xafe677d9,
    "bhop_kuusipuu" => 0x10731f25,
    "bhop_lanternhalls" => 0x272fb784,
    "bhop_lego2" => 0xa5caf7be,
    "bhop_mampu_v2" => 0x76a54406,
    "bhop_matans" => 0xffe35f8a,
    "bhop_merzy" => 0x8dd32693,
    "bhop_metra2" => 0x205f296f,
    "bhop_monster_jam" => 0x811ea36b,
    "bhop_monster_jam_fixd" => 0x27b8c675 as "bhop_monster_jam",
    "bhop_nevercu" => 0xb542227f,
    "bhop_nextgen" => 0xa6de7301,
    "bhop_nono2" => 0xc2e76ee8,
    "bhop_octagon" => 0xcac91f69,
    "bhop_om_final" => 0x67dad8de,
    "bhop_overgrown" => 0xde13a0fb,
    "bhop_payback" => 0x4e09abdb,
    "bhop_pietorture2" => 0x8209fefb,
    "bhop_ragequit" => 0x7b081015,
    "bhop_rippcpie" => 0x934f2968,
    "bhop_ski" => 0x86b6cb9f,
    "bhop_space_lego" => 0xdf4b8a25,
    "bhop_starlight" => 0x43a770a8,
    "bhop_strvfe02" => 0x173504bf,
    "bhop_synced_v2" => 0xf07f8e52,
    "bhop_tupasplash" => 0x69c5f8df,
    "bhop_west" => 0x930858e5,
    "bhop_xenon" => 0x37fcf6f1,
}

pub(super) fn profile(name: &str, directory: u32) -> Option<&'static str> {
    COURSES.iter().find_map(|&(stem, id, data)| {
        (directory == id && name.eq_ignore_ascii_case(stem)).then_some(data)
    })
}
