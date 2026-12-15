//! Offline controller waypoints authored by probing the installed course.
//! Coordinates are in world units. Bends describe an intermediate aim point
//! and a steering duration. The pilot uses target heights only to predict landing times.
use super::Leg::{self, *};

#[rustfmt::skip]
pub(super) const LINE: &[Leg] = &[
    // Lower columns and spiral
    Wait(60), Run(0, -200), Hop(0, 0, 48), Hop(0, 256, 48), Hop(72, 440, 48), Hop(0, 624, 48),
    Hop(184, 860, 48), Hop(184, 1048, 80), Hop(112, 1424, 80), Hop(172, 1748, 80),
    Bend(222, 1894, 24), Drop(352, 1912, 96), Hop(400, 2080, 112), Hop(352, 2248, 128),
    Hop(144, 2248, 144), Hop(0, 2128, 160), Hop(72, 1944, 192), Hop(168, 2120, 208),
    Hop(72, 2320, 240), Hop(0, 2444, 256),
    // Window and rising spiral
    Run(0, 2500), Hop(0, 2736, 64), Hop(224, 2960, 64), Hop(384, 3120, 64), Hop(384, 3344, 64),
    Hop(384, 3488, 64), Hop(564, 3596, 64), Hop(780, 3576, 64), Hop(1000, 3720, 80),
    Hop(1050, 3976, 96), Hop(810, 4048, 112), Hop(580, 4032, 128), Hop(476, 4064, 144),
    Hop(368, 4440, 64), Hop(308, 4716, 112), Hop(148, 4876, 144), Hop(0, 4932, 160),
    // Narrow gaps, then launch through the booster
    Hop(0, 5140, 192), Hop(96, 5512, 48), Hop(100, 5678, 48), Hop(96, 5912, 48), Hop(90, 6024, 48),
    Hop(112, 6256, 48), Hop(144, 6408, 48), Hop(72, 6592, 48), Hop(-112, 6664, 48),
    Hop(-296, 6736, 48), Hop(-296, 6848, 48), Hop(-128, 6976, 48), Hop(0, 7104, 80),
    Hop(128, 6976, 112), Hop(0, 6848, 144), Run(0, 6900), Hop(0, 6980, 180), Hop(0, 7416, 152),
    // Climb to the upper return
    Hop(0, 7632, 152), Hop(0, 7824, 152), Hop(0, 8048, 152), Hop(152, 8160, 152),
    Hop(228, 8508, 80), Hop(412, 8692, 96), Hop(464, 8920, 112), Hop(412, 9148, 128),
    Hop(228, 9332, 144), Hop(0, 9328, 160), Hop(228, 9332, 144), Hop(0, 9328, 160),
    Hop(164, 9244, 176), Hop(324, 9084, 192), Hop(296, 8920, 208), Hop(324, 8756, 224),
    Hop(164, 8596, 240), Hop(0, 8552, 256), Hop(0, 8664, 272), Hop(72, 8848, 304),
    Hop(144, 8920, 320), Hop(296, 8920, 336), Hop(464, 8990, 352), Hop(354, 9248, 368),
    Hop(168, 9440, 368), Hop(354, 9632, 368), Hop(464, 9890, 384), Hop(412, 10192, 400),
    Hop(192, 10376, 400), Hop(0, 10424, 416), Hop(0, 10320, 432), Hop(156, 10276, 448),
    Hop(316, 10116, 464), Hop(360, 9960, 480), Hop(316, 9804, 496), Hop(156, 9644, 512),
    Hop(0, 9440, 528), Hop(212, 9340, 544), Hop(390, 9172, 544), Hop(464, 8920, 560),
    Hop(400, 8656, 576), Hop(222, 8512, 576), Hop(0, 8456, 592), Hop(0, 8320, 576),
    // Last columns and finish
    Hop(-80, 8180, 576), Hop(-72, 8000, 576), Hop(40, 7776, 576), Hop(0, 7540, 544),
];
