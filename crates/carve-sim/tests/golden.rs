use anyhow::Result;
use carve_bsp::collision::{CollisionBuilder, SOLID};
use carve_sim::{
    Bounds, Physics, Player, RulesManifest, Style, UserCmd, Vec3, buttons, move_player,
};
use sha2::{Digest, Sha256};

#[test]
fn version_one_traces() -> Result<()> {
    let mut builder = CollisionBuilder::default();
    builder.cuboid(
        Bounds::new(Vec3::splat(-32000.), Vec3::new(32000., 32000., 0.)),
        SOLID,
        0,
    )?;
    let world = builder.finish();
    let mut hashes = Vec::new();
    for cfg in [Physics::SURF, Physics::BHOP, Physics::SDK] {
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
            for lane in words {
                h.update(lane.to_le_bytes());
            }
            h.update([r.jumped as u8, r.landed as u8]);
        }
        hashes.push(format!("{} {:x}", manifest.profile(), h.finalize()));
    }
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
fn rules_identity_covers_course_style_and_takeoff_cap() {
    let m = RulesManifest {
        physics: Physics::SURF,
        style: Style::Normal,
        course: [0; 32],
    };
    let mut other = m;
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
