use super::*;
use carve_bsp::collision::{CollisionBuilder, Hull, Plane};

fn fixture() -> Result<(Scene, Identity)> {
    let visibility = Visibility::from_cache(
        &[-1i32, 0, 1, 1, 0, 0, 0]
            .into_iter()
            .flat_map(i32::to_le_bytes)
            .collect::<Vec<_>>(),
    )?;
    let mut scene = Scene {
        vertices: vec![],
        placements: vec![],
        moving: vec![],
        plan: Plan::new(visibility),
        atlas: Atlas {
            width: 1,
            height: 1,
            charts: 0,
            positions: vec![],
            data: vec![255; 4],
        },
        sky: Sky {
            name: "blue".into(),
            sun: Vec3::Z,
            origin: Vec3::ZERO,
            scale: 1.,
            area: None,
            fog: Fog::new(None),
            world_fog: Fog::new(None),
        },
        library: Library::new(1024),
        counts: Counts::default(),
    };
    let hull = Hull {
        bounds: Bounds {
            min: Vec3::splat(-16.),
            max: Vec3::splat(16.),
        },
        planes: [Vec3::X, -Vec3::X, Vec3::Y, -Vec3::Y, Vec3::Z, -Vec3::Z]
            .map(|normal| Plane {
                normal,
                distance: 16.,
            })
            .into(),
    };
    let collision = CollisionBuilder::default().finish_with_props(vec![hull])?;
    scene.complete_props(&collision)?;
    let id = Identity {
        content: collision.content,
        source: Source {
            directory: 1,
            gameplay: 2,
            supplement: 3,
        },
        provenance: Provenance::OriginalCc0("carve fixture".into()),
    };
    Ok((scene, id))
}

#[test]
fn collision_only_bevels_cover_every_face_and_repeat_exactly() -> Result<()> {
    let (mut scene, id) = fixture()?;
    scene.counts.hdr = true;
    scene.sky.area = Some(3);
    scene.sky.fog = Fog {
        color: Vec3::new(0.1, 0.2, 0.3),
        start: 16.,
        end: 1024.,
        density: 0.38,
    };
    scene.sky.world_fog = Fog {
        color: Vec3::splat(0.8),
        start: 64.,
        end: 2048.,
        density: 0.79,
    };
    assert_eq!(scene.counts.proxies, 1);
    let contact = Contacts::new(&scene);
    assert_eq!(contact.at(Vec3::Z * 16.), Semantic::Metal);
    assert_eq!(contact.at(Vec3::Y * 55.), Semantic::Concrete);
    assert_eq!(scene.vertices.len(), 6 * 4 * 2);
    assert_eq!(scene.plan.source.len(), 6 * (4 * 6 + 6));
    for triangle in scene.plan.source.as_chunks::<3>().0 {
        let v = |id: u32| Vec3::from_array(scene.vertices[id as usize].position);
        let (a, b, c) = (v(triangle[0]), v(triangle[1]), v(triangle[2]));
        assert!((b - a).cross(c - a).dot(a) > 0.);
    }
    let bytes = encode(&scene, &id)?;
    let (mut restored, m) = decode(&bytes)?;
    assert_eq!(m.identity, id);
    assert!(restored.counts.hdr);
    assert_eq!(restored.sky.area, Some(3));
    assert_eq!(restored.sky.fog.density, 0.38);
    assert_eq!(restored.sky.world_fog.end, 2048.);
    assert_eq!(bytes, encode(&restored, &id)?);
    let paint = restored.spawn_distances(Vec3::X);
    assert_eq!(paint, vec![0.]);
    assert!(m.identity.provenance.distributable("carve fixture"));
    assert!(!m.identity.provenance.distributable("wrong"));
    assert!(!Provenance::LocalCache.distributable("local-cache"));
    assert!(Provenance::ClearedCommunity("approved".into()).distributable("approved"));
    Ok(())
}

#[test]
fn mutations_bounded_and_semantic_rejections_survive_rehash() -> Result<()> {
    let (mut scene, id) = fixture()?;
    let bytes = encode(&scene, &id)?;
    for end in 0..bytes.len() {
        assert!(decode(&bytes[..end]).is_err());
    }
    let mut seed = 0x938967u32;
    for _ in 0..1024 {
        seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
        let mut bad = bytes.clone();
        bad[seed as usize % bytes.len()] ^= 1 << (seed >> 29);
        if let Ok((scene, m)) = decode(&bad) {
            // zstd permits alternate, semantically identical representations.
            assert_eq!(encode(&scene, &m.identity)?, bytes);
        }
    }
    let mut oversized = bytes.clone();
    oversized[48..52].copy_from_slice(&u32::MAX.to_le_bytes());
    assert!(decode(&oversized).is_err());
    let mut nan = sections(&scene, &id)?;
    nan[3][..4].copy_from_slice(&f32::NAN.to_le_bytes());
    assert!(decode(&pack(nan)?).is_err());
    let mut bad_index = sections(&scene, &id)?;
    bad_index[4][8..12].copy_from_slice(&u32::MAX.to_le_bytes());
    assert!(decode(&pack(bad_index)?).is_err());
    let mut atlas = sections(&scene, &id)?;
    atlas[5].push(0);
    assert!(decode(&pack(atlas)?).is_err());
    scene.library.groups.push(Sheets {
        dimensions: Dimensions {
            width: 4096,
            height: 4096,
            mips: 1,
            block: None,
        },
        layers: (0..9)
            .map(|_| Layer {
                path: "materials/metal.vtf".into(),
                frame: 0,
                vtf: None,
            })
            .collect(),
    });
    assert!(decode(&encode(&scene, &id)?).is_err());
    scene.library.groups[1].layers.truncate(1);
    scene.library.groups[1].layers[0].path = "../a.vtf".into();
    assert!(decode(&encode(&scene, &id)?).is_err());
    scene.library.groups[1].layers[0].path = "test.vtf".into();
    scene.library.entries[0].batch.primary = 1;
    scene.library.entries[0].paint.params = [42, 0, (Semantic::Metal as u32) << 12 | 1, 0];
    assert!(decode(&encode(&scene, &id)?).is_err());
    Ok(())
}

#[test]
fn rejects_pre_water_and_volume_cache_before_decompression() -> Result<()> {
    let (scene, id) = fixture()?;
    let mut bytes = encode(&scene, &id)?;
    assert_eq!(&bytes[8..10], &2u16.to_le_bytes());
    bytes[8..10].copy_from_slice(&1u16.to_le_bytes());
    assert!(matches!(decode(&bytes),Err(e) if e.to_string()=="bad CVMAPVIS header"));
    Ok(())
}
