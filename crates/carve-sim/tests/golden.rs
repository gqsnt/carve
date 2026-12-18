use anyhow::Result;
use carve_bsp::collision::{CollisionBuilder, SOLID};
use carve_sim::{
    Bounds, Physics, Player, RulesManifest, Style, UserCmd, Vec3, buttons, move_player,
};
use sha2::{Digest, Sha256};

#[test]
fn version_one_traces() -> Result<()> {
    let hashes = traces(carve_sim::SimRevision::V1)?;
    assert_eq!(
        hashes,
        [
            "css_surf_v1 0d1c67ce88936b7c243bba5ae13506c5cde2987b68c184b83a8f0ec8af9e4ea0",
            "css_bhop_v1 17c0df3a62e65a3a1ec50c722775b57be8b80ac865419e9c09c8b49381a85860",
            "sdk_v1 47bf491dd9b8b69a8d9aa3e9ce06ff553de6a4b85f96daa80ee684732462c43a"
        ]
    );
    Ok(())
}

#[test]
fn version_two_traces() -> Result<()> {
    let hashes = traces(carve_sim::SimRevision::V2)?;
    println!("{hashes:?}");
    assert_eq!(
        hashes,
        [
            "css_surf_v2 013e9c0d3db396393f91a13d5823af38f13cfa32beada4111ccf1730a99dfd3c",
            "css_bhop_v2 8d0a71590f461c3ad7be50c9d2c9e6528f96684870beb0a4d23763cd14a60f13",
            "sdk_v2 95160506adb79fb0f16a8bcb2c5a0ec95d1cb0174a1fb9d34c611d14ad6c4349"
        ]
    );
    Ok(())
}

fn traces(revision: carve_sim::SimRevision) -> Result<Vec<String>> {
    let mut builder = CollisionBuilder::default();
    builder.cuboid(
        Bounds::new(Vec3::splat(-32000.), Vec3::new(32000., 32000., 0.)),
        SOLID,
        0,
    )?;
    let world = builder.finish();
    let mut hashes = Vec::new();
    for mut cfg in [Physics::SURF, Physics::BHOP, Physics::SDK] {
        if revision == carve_sim::SimRevision::V1 {
            if cfg == Physics::SURF {
                cfg.max_velocity = 10000.;
            }
            cfg.revision = revision;
        }
        assert_eq!(Physics::from_bytes(&cfg.bytes()), Some(cfg));
        let manifest = RulesManifest {
            physics: cfg,
            style: Style::Normal,
            course: [0; 32],
        };
        let mut h = Sha256::new();
        h.update(manifest.digest());
        let mut p = Player {
            position: Vec3::Z * 0.03125,
            ground: Some(0),
            velocity: Vec3::new(500., 250., 0.),
            ..Player::default()
        };
        let mut rng = 0x5ca1cafe_u32;
        for i in 0..4096 {
            rng = rng.wrapping_mul(1664525).wrapping_add(1013904223);
            let cmd = UserCmd {
                yaw: ((rng >> 8) as i32 - 0x800000) as f32 / 512.,
                pitch: (i % 161 - 80) as f32,
                side: if i % 7 < 3 { 400. } else { -400. },
                forward: if rng & 4 == 0 { 400. } else { 0. },
                buttons: if i % 5 != 4 { buttons::JUMP } else { 0 }
                    | if i % 92 < 20 { buttons::DUCK } else { 0 },
                ..UserCmd::default()
            };
            let r = move_player(&world, &cfg, &mut p, cmd);
            let words = p.words();
            assert_eq!(Player::from_words(words), Some(p));
            assert_eq!(
                Player::from_words_for(revision, words).map(Player::words),
                Some(words)
            );
            for lane in words {
                h.update(lane.to_le_bytes());
            }
            h.update([r.jumped as u8, r.landed as u8]);
        }
        hashes.push(format!("{} {:x}", manifest.profile(), h.finalize()));
    }
    Ok(hashes)
}

#[test]
fn rules_identity_covers_course_style_and_takeoff_cap() {
    let m = RulesManifest {
        physics: Physics::SURF,
        style: Style::Normal,
        course: [0; 32],
    };
    let mut other = m;
    other.physics.contact_offset = true;
    assert_ne!(other.digest(), m.digest());
    let mut encoded = other.physics.bytes();
    assert_eq!(Physics::from_bytes(&encoded), Some(other.physics));
    encoded[2] &= !16; // v1 cannot opt into a v2-only offset
    assert!(Physics::from_bytes(&encoded).is_none());
    other = m;
    other.physics.equalize_weapon_speed = true;
    assert_ne!(other.digest(), m.digest());
    assert_eq!(
        Physics::from_bytes(&other.physics.bytes()),
        Some(other.physics)
    );
    other = m;
    other.physics.bunnyhop_cap = None;
    assert_ne!(other.digest(), m.digest());
    assert_ne!(
        RulesManifest {
            style: Style::Scroll,
            ..m
        }
        .digest(),
        m.digest()
    );
    assert_ne!(
        RulesManifest {
            course: [1; 32],
            ..m
        }
        .digest(),
        m.digest()
    );
    let mut invalid = m.physics.bytes();
    invalid[3..7].copy_from_slice(&f32::NAN.to_le_bytes());
    assert!(Physics::from_bytes(&invalid).is_none());
}

#[test]
fn player_from_words_for_freezes_both_25_word_layouts() -> Result<()> {
    use anyhow::Context;
    use carve_sim::{
        MoveMode,
        SimRevision::{V1, V2},
        Weapon,
    };

    // Independent V1 checkpoint with negative zero, a one-ULP velocity,
    // a ladder normal, crouch, water and a non-default style.
    let words: [u32; 25] = [
        0x8000_0000,
        0,
        0,
        0x3f80_0001,
        0,
        0,
        0,
        0,
        0,
        0,
        0,
        4,
        u32::MAX,
        1 | (3 << 2) | (1 << 5) | (2 << 7),
        0x3f80_0000,
        0x3f80_0000,
        0,
        0x423c_0000,
        0,
        0,
        0,
        0,
        0xbf80_0000,
        0,
        0,
    ];
    for revision in [V1, V2] {
        let p = Player::from_words_for(revision, words).context("legacy checkpoint")?;
        assert_eq!(p.words(), words);
        assert_eq!(p.mode, MoveMode::Ladder);
        assert_eq!(p.style, Style::HalfSideways);
        assert_eq!(p.ladder_normal, -Vec3::X);
        assert!(p.ducked && p.water_level == 2);
        assert!(Player::from_words_for(revision, &words[..24]).is_none());
        let mut extended = words.to_vec();
        extended.push(0);
        assert!(Player::from_words_for(revision, extended).is_none());
        for (index, bad) in [
            (0, f32::NAN.to_bits()),
            (11, 1 << 31),
            (13, 3),
            (13, 6 << 2),
            (13, 5 << 10),
            (13, 5 << 13),
            (13, 1 << 31),
        ] {
            let mut invalid = words;
            invalid[index] = bad;
            assert!(Player::from_words_for(revision, invalid).is_none());
        }
    }
    for (index, bit) in [
        (11, buttons::ATTACK),
        (11, buttons::EQUIP),
        (13, 1 << 9),
        (13, 4 << 10),
    ] {
        let mut updated = words;
        updated[index] |= bit;
        assert!(Player::from_words_for(V1, updated).is_none());
        let p = Player::from_words_for(V2, updated).context("V2 checkpoint")?;
        assert_eq!(p.words(), updated);
        assert_eq!(p.base_active, bit == 1 << 9);
        assert_eq!(p.equipment.active == Weapon::Scout, bit == 4 << 10);
    }
    Ok(())
}
