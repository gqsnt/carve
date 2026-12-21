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
        atmosphere: Atmosphere::read(&Entities::default(), false, None),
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

/// Frozen hex is the original CC0 cube from each historical writer's own
/// fixture() and encode() at 32ba6224 (v2) and 11212610 (v3). Producing
/// these witnesses does not depend on the current section encoder.
#[test]
fn historical_writers_load_and_recook_the_same_cube_as_v4() -> Result<()> {
    for (version, len, source) in [
        (2u16, 956, include_str!("witness/v2.hex")),
        (3u16, 957, include_str!("witness/v3.hex")),
    ] {
        let compact: String = source.split_ascii_whitespace().collect();
        assert_eq!(compact.len(), 2 * len);
        let bytes = (0..len)
            .map(|i| u8::from_str_radix(&compact[i * 2..i * 2 + 2], 16))
            .collect::<Result<Vec<_>, _>>()?;
        assert_eq!(&bytes[8..10], &version.to_le_bytes());
        for cut in 0..bytes.len() {
            assert!(decode(&bytes[..cut]).is_err());
        }
        let (scene, original) = decode(&bytes)?;
        assert_eq!(scene.vertices.len(), 48);
        assert_eq!(scene.plan.source.len(), 180);
        assert_eq!(scene.counts.proxies, 1);
        assert!(original.identity.provenance.distributable("carve fixture"));
        assert!(scene.atmosphere.beams.is_empty() && scene.plan.gates.is_empty());
        let next = encode(&scene, &original.identity)?;
        assert_eq!(&next[8..10], &4u16.to_le_bytes());
        let (restored, manifest) = decode(&next)?;
        assert_eq!(manifest.identity, original.identity);
        assert_eq!(restored.plan.source, scene.plan.source);
        assert_eq!(restored.sky.name, "blue");
        assert_eq!(encode(&restored, &manifest.identity)?, next);
    }
    Ok(())
}

#[test]
fn rejects_unsupported_versions_and_accepts_v3_before_recooking() -> Result<()> {
    let (scene, id) = fixture()?;
    let bytes = encode(&scene, &id)?;
    assert_eq!(&bytes[8..10], &4u16.to_le_bytes());
    for bad in [1u16, 5u16] {
        let mut wrong = bytes.clone();
        wrong[8..10].copy_from_slice(&bad.to_le_bytes());
        assert!(matches!(decode(&wrong), Err(e) if e.to_string() == "bad CVMAPVIS header"));
    }
    // Re-sign an identical payload as v3 (wire format matches v4) and confirm decode succeeds.
    let mut v3 = bytes.clone();
    v3[8..10].copy_from_slice(&3u16.to_le_bytes());
    let mut sizes = [(0usize, 0usize); N];
    let mut off = 16 + 32;
    for slot in &mut sizes {
        let raw = u32::from_le_bytes(v3[off..off + 4].try_into()?) as usize;
        let cmp = u32::from_le_bytes(v3[off + 4..off + 8].try_into()?) as usize;
        *slot = (raw, cmp);
        off += 8;
    }
    let mut digest = signature(3);
    let mut dec = zstd::bulk::Decompressor::new()?;
    let mut pos = HEADER;
    for (i, &(raw, cmp)) in sizes.iter().enumerate() {
        let data = dec.decompress(&v3[pos..pos + cmp], raw)?;
        hash(&mut digest, i, &data);
        pos += cmp;
    }
    let sha: [u8; 32] = digest.finalize().into();
    v3[16..48].copy_from_slice(&sha);
    let (decoded, _) = decode(&v3)?;
    assert_eq!(decoded.vertices.len(), scene.vertices.len());
    Ok(())
}

#[test]
fn dynamic_studio_visibility_scale_culling_and_cache_parity() -> Result<()> {
    use carve_assets::test_support::{archive, studio};
    let (m, v, x) = studio();
    let entities = Entities::parse(br#"
        { "classname" "prop_dynamic" "model" "models/test.mdl" "origin" "10 0 0"
          "modelscale" "2" "fademindist" "8" "fademaxdist" "20" "fadescale" "1.5" }
        { "classname" "prop_dynamic_override" "model" "MODELS/test.mdl" "angles" "0 90 0" "skin" "1" }
        { "classname" "prop_dynamic_override" "model" "models/test.mdl" "StartDisabled" "1" }
        { "classname" "prop_dynamic" "model" "models/test.mdl" "rendermode" "10" }
        { "classname" "prop_dynamic" "model" "models/test.mdl" "rendermode" "1" "renderamt" "0" }
        { "classname" "prop_dynamic" "model" "../outside.mdl" }
    "#.to_vec())?;
    for double in [false, true] {
        let vmt = format!("VertexLitGeneric {{ $nocull {} }}", u8::from(double));
        let (mut assets, file) = archive(&[
            ("models/test.mdl", &m),
            ("models/test.vvd", &v),
            ("models/test.dx90.vtx", &x),
            ("materials/test/brick.vmt", vmt.as_bytes()),
        ])?;
        let (mut scene, id) = fixture()?;
        scene.props(&mut assets, Default::default(), &entities)?;
        drop(assets);
        std::fs::remove_file(file)?;
        assert_eq!(scene.counts.props, 2);
        assert_eq!(scene.placements.len(), 2);
        assert_eq!(scene.placements[0].x, [2., 0., 0., 10.]);
        assert!((scene.placements[1].y[0] - 1.).abs() < 1e-5);
        assert_eq!(scene.plan.gates.len(), 1);
        assert_eq!(scene.plan.gates[0].distance, 30.);
        assert_eq!(scene.plan.gates[0].fade_start, 12.);
        let bytes = encode(&scene, &id)?;
        let (mut scene, _) = decode(&bytes)?;
        assert_eq!(encode(&scene, &id)?, bytes);
        let piece = &scene.plan.pieces[1];
        assert!(matches!(&piece.members, Members::Prop(range) if range.len() == 1));
        let base = scene.placements[0].info[0] as usize;
        assert_eq!(scene.vertices[base].id & SINGLE_SIDED == 0, double);
        let camera = |z| Camera {
            eye: Vec3::new(10., 0., z),
            pitch: if z > 0. { 90. } else { -90. },
            yaw: 0.,
            fov: 90.,
            aspect: 1.6,
        };
        if !double {
            for &tri in scene.plan.source[piece.indices.start as usize..piece.indices.end as usize]
                .as_chunks::<3>()
                .0
            {
                for z in [25., -25.] {
                    let [a, b, c] = tri.map(|i| {
                        let p = Vec3::from_array(scene.vertices[base + i as usize].position);
                        camera(z)
                            .matrix()
                            .project_point3(p * 2. + Vec3::X * 10.)
                            .truncate()
                    });
                    assert_eq!((b - a).perp_dot(c - a) > 0., z > 0.);
                }
            }
        }
        scene.plan.full = true;
        let blending = |s: &Scene| {
            s.plan
                .draws
                .iter()
                .filter(|d| d.batch.pass == Pass::Blend)
                .map(|d| d.indices.len())
                .sum::<usize>()
        };
        assert!(scene.plan.update(camera(11.)));
        assert_eq!(blending(&scene), 0);
        assert!(scene.plan.update(camera(13.)));
        assert_eq!(blending(&scene), 6);
        assert!(!scene.plan.update(camera(29.)));
        assert_eq!(blending(&scene), 6);
        let near = scene.plan.indices.len();
        assert!(scene.plan.update(camera(31.)));
        assert_eq!(scene.plan.indices.len() + 6, near);
        assert!(scene.plan.update(camera(10.)));
        assert_eq!(blending(&scene), 0);
        scene.placements[0].info[2] = f32::NAN.to_bits();
        assert!(decode(&encode(&scene, &id)?).is_err());
        scene.placements[0].info[2] = 12_f32.to_bits();
        scene.plan.pieces[1].gate = 0;
        assert!(decode(&encode(&scene, &id)?).is_err());
        scene.plan.pieces[1].gate = 2;
        assert!(decode(&encode(&scene, &id)?).is_err());
    }
    Ok(())
}

#[test]
fn visual_v2_read_and_v3_atmosphere_validation() -> Result<()> {
    let (mut scene, id) = fixture()?;
    // One free proxy, no leaves, no distance gates. Reconstruct the v2
    // metadata tail and draw record and hash under the original domain.
    let mut previous = sections(&scene, &id)?;
    let len = previous[0].len();
    previous[0].truncate(len - 9);
    let at = 8 + 4 * scene.plan.source.len();
    previous[4].drain(at..at + 4);
    let n = previous[4].len();
    previous[4].drain(n - 5..n - 1);
    let (v2, manifest) = decode(&pack_version(previous, 2)?)?;
    assert_eq!(manifest.identity, id);
    assert_eq!(v2.plan.source, scene.plan.source);
    assert!(v2.plan.gates.is_empty() && v2.atmosphere.beams.is_empty());
    let entities = Entities::parse(
        br#"
        { "classname" "env_laser" "origin" "1 0 0" "LaserTarget" "target" "spawnflags" "1" }
        { "classname" "info_target" "origin" "1 1 1" "targetname" "target" }
        { "classname" "color_correction" "filename" "maps/grade.raw" }
    "#
        .to_vec(),
    )?;
    scene.atmosphere = Atmosphere::read(&entities, false, None);
    let b = encode(&scene, &id)?;
    let (mut restored, _) = decode(&b)?;
    assert_eq!(restored.atmosphere.beams, scene.atmosphere.beams);
    assert_eq!(restored.atmosphere.correction, scene.atmosphere.correction);
    assert_eq!(encode(&restored, &id)?, b);
    restored.atmosphere.beams[0].width = -1.;
    assert!(decode(&encode(&restored, &id)?).is_err());
    scene
        .atmosphere
        .correction
        .as_mut()
        .context("correction")?
        .path = "../outside.raw".into();
    assert!(decode(&encode(&scene, &id)?).is_err());
    Ok(())
}
