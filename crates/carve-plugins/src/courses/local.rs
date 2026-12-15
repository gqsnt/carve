//! Locally authored courses. Both the filename stem and the BSP directory
//! must agree. Installing a different revision never selects stale zones.
macro_rules! courses {
    ($($stem:literal => $id:literal),+ $(,)?) => {
        pub(super) const COURSES: &[(&str, u32, &str)] = &[
            $(($stem, $id, include_str!(concat!("../../courses/", $stem, ".zones")))),+
        ];
    };
}

courses! {
    "bhop_1st" => 0x09d4fb1e,
    "bhop_alos" => 0xb1409ecb,
    "bhop_eazy_v2" => 0xec36e9ce,
    "bhop_lego2" => 0xa5caf7be,
    "bhop_octagon" => 0xcac91f69,
    "bhop_strvfe02" => 0x173504bf,
}

pub(super) fn profile(name: &str, directory: u32) -> Option<&'static str> {
    COURSES.iter().find_map(|&(stem, id, data)| {
        (directory == id && name.eq_ignore_ascii_case(stem)).then_some(data)
    })
}
