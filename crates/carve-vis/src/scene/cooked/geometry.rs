use super::*;
use carve_bsp::Mat3;

fn fog(w: &mut Writer, f: Fog) {
    w.vector(f.color);
    w.floats([f.start, f.end, f.density]);
}
fn read_fog(r: &mut Reader<'_>) -> Result<Fog> {
    let f = Fog {
        color: r.vector()?,
        start: r.float()?,
        end: r.float()?,
        density: r.float()?,
    };
    ensure!(
        f.color.min_element() >= 0.
            && f.color.max_element() <= 1.
            && (0.0..=1.0).contains(&f.density)
            && f.start.abs() <= 1e6
            && f.end.abs() <= 2e6,
        "invalid fog"
    );
    Ok(f)
}
pub(super) fn metadata(s: &Scene, id: &Identity) -> Result<Vec<u8>> {
    let mut w = Writer::default();
    let src = id.source;
    w.word(src.directory);
    w.word(src.gameplay);
    w.word(src.supplement);
    w.0.extend(id.content.map_sha256);
    w.0.extend(id.content.supplement_sha256);
    w.byte(match id.provenance {
        Provenance::LocalCache => 0,
        Provenance::OriginalCc0(_) => 1,
        Provenance::ClearedCommunity(_) => 2,
    });
    w.string(id.provenance.rights().unwrap_or(""))?;
    w.word(s.atlas.width);
    w.word(s.atlas.height);
    w.word(s.atlas.charts as u32);
    let c = &s.counts;
    for n in [
        c.faces,
        c.displacements,
        c.sky_faces,
        c.hidden,
        c.props,
        c.missing_props,
        c.invalid_props,
        c.model_vertices,
        c.expanded_vertices,
        c.adjusted_uv,
        c.proxies,
    ] {
        w.word(u32::try_from(n)?);
    }
    w.byte(u8::from(c.hdr));
    let sky = &s.sky;
    w.string(&sky.name)?;
    w.vector(sky.sun);
    w.vector(sky.origin);
    w.float(sky.scale);
    w.short(sky.area.unwrap_or(0));
    fog(&mut w, sky.fog);
    fog(&mut w, sky.world_fog);
    w.word(s.placements.len() as u32);
    for p in &s.placements {
        for row in [p.x, p.y, p.z] {
            w.floats(row);
        }
        for n in p.info {
            w.word(n);
        }
    }
    w.word(s.moving.len() as u32);
    for m in &s.moving {
        w.word(m.entity);
        w.word(m.base);
        w.float(m.scale);
        w.vector(m.previous);
        w.floats(m.rotation.to_cols_array());
        w.vector(m.origin);
    }
    let atmosphere = &s.atmosphere;
    w.float(atmosphere.exposure);
    w.word(atmosphere.beams.len() as u32);
    for beam in &atmosphere.beams {
        w.vector(beam.start);
        w.vector(beam.end);
        w.vector(beam.color);
        w.floats([beam.width, beam.alpha]);
    }
    w.byte(u8::from(atmosphere.correction.is_some()));
    if let Some(c) = &atmosphere.correction {
        w.string(&c.path)?;
        w.vector(c.origin);
        w.floats([c.max_weight, c.fade, c.min_falloff, c.max_falloff]);
    }
    Ok(w.0)
}

fn read_atmosphere(r: &mut Reader<'_>) -> Result<Atmosphere> {
    let exposure = r.float()?;
    ensure!((0.8..=2.4).contains(&exposure), "invalid exposure");
    let n = r.records(atmosphere::MAX_BEAMS, 44)?;
    let mut beams = Vec::with_capacity(n);
    for _ in 0..n {
        let beam = Beam {
            start: r.vector()?,
            end: r.vector()?,
            color: r.vector()?,
            width: r.float()?,
            alpha: r.float()?,
        };
        ensure!(
            beam.start != beam.end
                && beam.color.min_element() >= 0.
                && beam.color.max_element() <= 1.
                && (0.0..=1.).contains(&beam.alpha)
                && beam.width > 0.
                && beam.width <= 256.,
            "invalid light beam"
        );
        beams.push(beam);
    }
    let correction = if r.flag()? {
        let c = Correction {
            path: r.string()?,
            origin: r.vector()?,
            max_weight: r.float()?,
            fade: r.float()?,
            min_falloff: r.float()?,
            max_falloff: r.float()?,
        };
        ensure!(
            carve_assets::normalize(&c.path).as_deref() == Some(c.path.as_str())
                && c.path.ends_with(".raw")
                && (0.0..=1.).contains(&c.max_weight)
                && (0.0..=3600.).contains(&c.fade)
                && (0.0..=1e7).contains(&c.max_falloff)
                && (0.0..=c.max_falloff).contains(&c.min_falloff),
            "invalid color correction"
        );
        Some(c)
    } else {
        None
    };
    Ok(Atmosphere {
        exposure,
        beams,
        correction,
        lut: None,
    })
}
pub(super) struct Meta {
    pub width: u32,
    pub height: u32,
    pub charts: usize,
    pub counts: Counts,
    pub sky: Sky,
    pub atmosphere: Atmosphere,
    pub placements: Vec<Placement>,
    pub moving: Vec<MovingBrush>,
}
pub(super) fn read_metadata(data: &[u8], version: u16) -> Result<(Meta, Identity)> {
    let mut r = Reader(data);
    let source = Source {
        directory: r.word()?,
        gameplay: r.word()?,
        supplement: r.word()?,
    };
    let content = ContentIdentity {
        map_sha256: r.array()?,
        supplement_sha256: r.array()?,
    };
    let provenance = match (r.byte()?, r.string()?) {
        (0, s) if s.is_empty() => Provenance::LocalCache,
        (1, s) => Provenance::OriginalCc0(s),
        (2, s) => Provenance::ClearedCommunity(s),
        _ => bail!("unknown visual provenance"),
    };
    provenance.check()?;
    let width = r.word()?;
    let height = r.word()?;
    let charts = r.count(262144)?;
    ensure!(
        (1..=8192).contains(&width)
            && (1..=8192).contains(&height)
            && u64::from(width) * u64::from(height) * 4 <= SECTION_LIMITS[5] as u64,
        "atlas budget"
    );
    let counts = Counts {
        faces: r.count(262144)?,
        displacements: r.count(262144)?,
        sky_faces: r.count(262144)?,
        hidden: r.count(262144)?,
        props: r.count(16384)?,
        missing_props: r.count(16384)?,
        invalid_props: r.count(16384)?,
        model_vertices: r.count(MAX_VERTICES)?,
        expanded_vertices: r.count(1 << 30)?,
        adjusted_uv: r.count(MAX_VERTICES)?,
        proxies: r.count(131072)?,
        hdr: r.flag()?,
    };
    ensure!(
        counts.missing_props + counts.invalid_props <= counts.props
            && counts.displacements <= counts.faces
            && counts.sky_faces <= counts.faces,
        "inconsistent visual statistics"
    );
    let sky = Sky {
        name: r.string()?,
        sun: r.vector()?,
        origin: r.vector()?,
        scale: r.float()?,
        area: Some(r.short()?).filter(|&v| v != 0),
        fog: read_fog(&mut r)?,
        world_fog: read_fog(&mut r)?,
    };
    ensure!(
        (1.0..=256.).contains(&sky.scale) && sky.sun.length_squared() < 1.01,
        "invalid sky"
    );
    let n = r.records(32768, 64)?;
    let mut placements = Vec::with_capacity(n);
    for _ in 0..n {
        let p = Placement {
            x: r.floats()?,
            y: r.floats()?,
            z: r.floats()?,
            info: [r.word()?, r.word()?, r.word()?, r.word()?],
        };
        let near = f32::from_bits(p.info[2]);
        let far = f32::from_bits(p.info[3]);
        ensure!(
            p.info[0] < MAX_VERTICES as u32
                && matches!(p.info[1], 0 | SKY_WORLD)
                && (p.info[2..] == [0, 0]
                    || (version >= 3 && p.info[1] == 0 && near > 0. && near < far && far <= 1e9)),
            "bad placement"
        );
        placements.push(p);
    }
    let n = r.records(n.min(16384), 72)?;
    let mut moving = Vec::with_capacity(n);
    for p in placements.iter().take(n) {
        let m = MovingBrush {
            entity: r.word()?,
            base: r.word()?,
            scale: r.float()?,
            previous: r.vector()?,
            rotation: Mat3::from_cols_array(&r.floats()?),
            origin: r.vector()?,
        };
        ensure!(
            m.base == p.info[0]
                && p.info[2..] == [0, 0]
                && m.entity <= 1_000_000
                && (1.0..=256.).contains(&m.scale)
                && m.previous == Vec3::ZERO
                && m.rotation == Mat3::IDENTITY,
            "invalid initial brush"
        );
        moving.push(m);
    }
    let atmosphere = if version >= 3 {
        read_atmosphere(&mut r)?
    } else {
        Atmosphere::read(&Entities::default(), counts.hdr, None)
    };
    r.finish()?;
    Ok((
        Meta {
            atmosphere,
            width,
            height,
            charts,
            counts,
            sky,
            placements,
            moving,
        },
        Identity {
            source,
            content,
            provenance,
        },
    ))
}

pub(super) fn vertices(vertices: &[Vertex]) -> Vec<u8> {
    let mut w = Writer(Vec::with_capacity(vertices.len() * 36));
    for v in vertices {
        w.floats(v.position);
        w.floats(v.uv);
        w.floats(v.light);
        w.0.extend(v.normal.map(|n| n as u8));
        w.word(v.id);
    }
    w.0
}
pub(super) fn read_vertices(data: &[u8], materials: usize) -> Result<Vec<Vertex>> {
    ensure!(
        data.len().is_multiple_of(36) && (1..=MAX_VERTICES).contains(&(data.len() / 36)),
        "bad vertex size"
    );
    let mut r = Reader(data);
    let mut vertices = Vec::with_capacity(data.len() / 36);
    while !r.0.is_empty() {
        let v = Vertex {
            position: r.floats()?,
            uv: r.floats()?,
            light: r.floats()?,
            normal: r.array()?.map(|n| n as i8),
            id: r.word()?,
        };
        ensure!(
            (v.id & 65535) < materials as u32
                && v.id & !(65535 | SKY_BOX | SKY_WORLD | ONE_SIDED | SINGLE_SIDED | volume::MASK)
                    == 0,
            "invalid vertex material"
        );
        vertices.push(v);
    }
    Ok(vertices)
}

pub(super) fn plan(p: &Plan) -> Vec<u8> {
    let mut w = Writer::default();
    w.word(p.prop_leaves.len() as u32);
    for &leaf in &p.prop_leaves {
        w.short(leaf);
    }
    w.word(p.source.len() as u32);
    for &id in &p.source {
        w.word(id);
    }
    w.word(p.gates.len() as u32);
    for gate in &p.gates {
        w.vector(gate.bounds.min);
        w.vector(gate.bounds.max);
        w.float(gate.distance);
        w.byte(u8::from(gate.beyond));
    }
    w.word(p.pieces.len() as u32);
    for piece in &p.pieces {
        w.batch(piece.batch);
        w.vector(piece.center);
        w.float(piece.radius);
        w.word(piece.indices.start);
        w.word(piece.indices.end);
        w.word(piece.instance);
        w.word(piece.gate);
        match &piece.members {
            Members::Free => w.byte(0),
            Members::Face(id) => {
                w.byte(1);
                w.word(*id as u32);
            }
            Members::Brush {
                entity,
                visible,
                leaves,
            } => {
                w.byte(2);
                w.word(*entity);
                w.byte(u8::from(*visible));
                w.word(leaves.start as u32);
                w.word(leaves.end as u32);
            }
            Members::Prop(range) => {
                w.byte(3);
                w.word(range.start as u32);
                w.word(range.end as u32);
            }
        }
    }
    w.0
}

pub(super) fn read_plan(
    data: &[u8],
    v: Visibility,
    vertices: &[Vertex],
    placements: &[Placement],
    l: &Library,
    version: u16,
) -> Result<Plan> {
    let mut r = Reader(data);
    let mut p = Plan::new(v);
    let leaves = r.records(1 << 22, 2)?;
    p.prop_leaves = (0..leaves).map(|_| r.short()).collect::<Result<_>>()?;
    let n = r.records(MAX_INDICES, 4)?;
    ensure!(n > 0 && n.is_multiple_of(3), "bad index count");
    p.source = (0..n).map(|_| r.word()).collect::<Result<_>>()?;
    if version >= 3 {
        let gates = r.records(32768, 29)?;
        for _ in 0..gates {
            let bounds = Bounds::new(r.vector()?, r.vector()?);
            let distance = r.float()?;
            ensure!(
                bounds.valid() && distance > 0. && distance <= 1e9,
                "bad distance gate"
            );
            p.gate(bounds, distance, r.flag()?);
        }
    }
    let count = r.records(1_000_000, if version >= 3 { 38 } else { 34 })?;
    let mut work = 0;
    for _ in 0..count {
        let batch = r.batch(l.groups.len())?;
        let center = r.vector()?;
        let radius = r.float()?;
        ensure!(
            radius >= 0. && (radius <= 1e9 || radius == f32::MAX),
            "bad bounding sphere"
        );
        let indices = r.word()?..r.word()?;
        let instance = r.word()?;
        let gate = if version >= 3 {
            r.count(p.gates.len())? as u32
        } else {
            0
        };
        let members = match r.byte()? {
            0 => Members::Free,
            1 => {
                let face = r.word()? as usize;
                ensure!(face < p.visibility.face_count(), "bad PVS face");
                Members::Face(face)
            }
            2 => Members::Brush {
                entity: r.count(1_000_000)? as u32,
                visible: r.flag()?,
                leaves: {
                    let range = r.count(leaves)?..r.count(leaves)?;
                    ensure!(range.start <= range.end, "bad brush leaf range");
                    range
                },
            },
            3 => {
                let range = r.count(leaves)?..r.count(leaves)?;
                ensure!(range.start <= range.end, "bad prop leaf range");
                Members::Prop(range)
            }
            _ => bail!("unknown visibility membership"),
        };
        let src = p
            .source
            .get(indices.start as usize..indices.end as usize)
            .context("index span")?;
        ensure!(
            !src.is_empty() && src.len().is_multiple_of(3),
            "invalid triangle list"
        );
        work += src.len();
        ensure!(work <= 60_000_000, "expanded index budget");
        let base = if instance != 0 {
            ensure!(
                instance >= props::PROP_START && instance & 65535 == 0,
                "invalid instance encoding"
            );
            let slot = ((instance - props::PROP_START) >> 16) as usize;
            let transform = placements.get(slot).context("invalid transform")?;
            if transform.info[3] != 0 {
                // The gate was bounded by gates.len() above. Zero is
                // reserved for pieces that never change with distance.
                ensure!(gate != 0, "missing fade gate");
                let cut = &mut p.gates[gate as usize - 1];
                let origin = Vec3::new(transform.x[3], transform.y[3], transform.z[3]);
                let start = f32::from_bits(transform.info[2]);
                ensure!(
                    !cut.beyond
                        && cut.distance.to_bits() == transform.info[3]
                        && cut.bounds.min == origin
                        && cut.bounds.max == origin
                        && (cut.fade_start == 0. || cut.fade_start == start),
                    "invalid fade gate"
                );
                cut.fade_start = start;
            }
            transform.info[0]
        } else {
            0
        };
        ensure!(
            src.iter().all(|&index| (instance == 0 || index < 65536)
                && index < (vertices.len() as u32).saturating_sub(base)),
            "missing vertex"
        );
        p.pieces.push(Piece {
            gate,
            batch,
            center,
            radius,
            indices,
            members,
            instance,
        });
    }
    ensure!(
        count > 0 && p.pieces.is_sorted_by_key(|s| s.batch.pass),
        "unsorted draw passes"
    );
    r.finish()?;
    Ok(p)
}
