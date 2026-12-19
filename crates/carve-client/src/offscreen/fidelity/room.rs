//! Original one-cluster calibration room. A real BSP, embedded ZIP, VMTs,
//! VTFs and a four-vertex Studio model exercise the production loaders.
use carve_assets::test_support::{ints, rgba, studio};
use carve_bsp::lump::*;

fn lump(dst: &mut Vec<u8>, id: usize, data: &[u8]) {
    let offset = dst.len() as u32;
    ints(dst, 8 + id * 16, &[offset, data.len() as u32]);
    dst.extend(data);
}
fn floats(b: &mut [u8], at: usize, v: &[f32]) {
    for (field, n) in b[at..].as_chunks_mut::<4>().0.iter_mut().zip(v) {
        field.copy_from_slice(&n.to_le_bytes());
    }
}

#[derive(Default)]
struct Pak {
    data: Vec<u8>,
    directory: Vec<u8>,
    files: u16,
}
impl Pak {
    fn add(&mut self, name: &str, data: &[u8]) {
        self.files += 1;
        let mut h = [0; 30];
        h[..4].copy_from_slice(b"PK\x03\x04");
        h[4] = 20;
        ints(
            &mut h,
            14,
            &[crc32fast::hash(data), data.len() as u32, data.len() as u32],
        );
        h[26..28].copy_from_slice(&(name.len() as u16).to_le_bytes());
        self.directory.extend(b"PK\x01\x02\x14\0");
        self.directory.extend(&h[4..]);
        self.directory.extend([0; 10]);
        self.directory
            .extend((self.data.len() as u32).to_le_bytes());
        self.directory.extend(name.as_bytes());
        self.data.extend(h);
        self.data.extend(name.as_bytes());
        self.data.extend(data);
    }
    fn finish(mut self) -> Vec<u8> {
        let start = self.data.len() as u32;
        self.data.extend(&self.directory);
        self.data.extend(b"PK\x05\x06\0\0\0\0");
        self.data.extend(self.files.to_le_bytes());
        self.data.extend(self.files.to_le_bytes());
        self.data
            .extend((self.directory.len() as u32).to_le_bytes());
        self.data.extend(start.to_le_bytes());
        self.data.extend([0, 0]);
        self.data
    }
    fn texture(&mut self, name: &str, vmt: &str, pixel: impl Fn(usize, usize) -> [u8; 4]) {
        let edge = if name == "test/brick" { 512 } else { 128 };
        let pixels: Vec<_> = (0..edge * edge)
            .map(|i| pixel(i % edge, i / edge))
            .collect();
        self.add(
            &format!("materials/{name}.vtf"),
            &rgba(&pixels, edge as u16),
        );
        let shader = if vmt.is_empty() {
            format!("UnlitGeneric {{ $basetexture {name} }}")
        } else {
            vmt.into()
        };
        self.add(&format!("materials/{name}.vmt"), shader.as_bytes());
    }
}
fn materials() -> Vec<u8> {
    let mut pak = Pak::default();
    pak.texture("floor", "", |x, y| {
        let k = if x < 2 || y < 2 {
            16
        } else if x == 2 || y == 2 {
            61
        } else {
            41 + ((x * 7 + y * 3) % 4) as u8
        };
        [k, k + 12, k + 24, 255]
    });
    pak.texture("panels", "", |x, y| {
        let k = (y as i16 - 64).unsigned_abs() as u8 / 3;
        let grout = x < 2 || y < 2;
        if grout {
            [26, 35, 48, 255]
        } else if x < 6 {
            [59, 164, 188, 255]
        } else if y > 115 {
            [30, 50, 68, 255]
        } else {
            [46 + k, 76 + k, 106 + k, 255]
        }
    });
    pak.texture("trim", "", |_, _| [105, 230, 240, 255]);
    pak.texture("shadow", "", |_, _| [19, 26, 38, 255]);
    pak.texture("shutter", "", |x, y| {
        if (x + y) % 64 < 19 {
            [230, 123, 48, 255]
        } else {
            [44, 42, 49, 255]
        }
    });
    pak.texture(
        "window",
        "Refract { $normalmap window $dudvmap window $refractamount .25 }",
        |x, _| {
            if x % 32 < 16 {
                [255, 0, 255, 255]
            } else {
                [0, 255, 255, 255]
            }
        },
    );
    pak.texture(
        "gravel",
        r#"WorldVertexTransition {
        $basetexture gravel $basetexture2 moss
        $basetexturetransform2 "center 0 0 scale 2 2 translate .25 .5" }"#,
        |x, y| {
            let k = (((x * 7) ^ (y * 11) ^ (x * y)) % 40) as u8;
            [158 + k, 91 + k, 43 + k, 255]
        },
    );
    pak.texture("moss", "", |x, y| {
        let k = (((x * 11) ^ ((y + 8) * 7) ^ (x * y)) % 48) as u8;
        if x < 6 || y < 6 {
            [29, 93, 35, 255]
        } else {
            [38 + k, 134 + k, 45 + k, 255]
        }
    });
    pak.texture(
        "test/brick",
        "UnlitGeneric { $basetexture test/brick $alphatest 1 }",
        |x, y| {
            let r = (x as f32 - 255.5).hypot(y as f32 - 255.5) * 0.25;
            if !(34. ..=62.).contains(&r) {
                [0; 4]
            } else if !(38. ..=57.).contains(&r) {
                [255, 191, 79, 255]
            } else {
                [251, 85, 24, 255]
            }
        },
    );
    let (m, mut v, x) = studio();
    for (i, [u, w]) in [[1., 0.], [1., 1.], [0., 0.], [0., 1.]]
        .into_iter()
        .enumerate()
    {
        floats(
            &mut v,
            88 + i * 48 + 16,
            &[0., 64. - 128. * u, -64. + 128. * w, -1., 0., 0., u, 1. - w],
        );
    }
    pak.add("models/hoop.mdl", &m);
    pak.add("models/hoop.vvd", &v);
    pak.add("models/hoop.dx90.vtx", &x);
    let mut lut = vec![];
    for b in 0..32 {
        for g in 0..32 {
            for r in 0..32 {
                lut.extend([b, g, r].map(|i| (i * 255 / 31) as u8));
            }
        }
    }
    pak.add("materials/grade.raw", &lut);
    pak.finish()
}

#[derive(Default)]
struct Geometry {
    names: Vec<u8>,
    table: Vec<u8>,
    textures: Vec<u8>,
    info: Vec<u8>,
    points: Vec<u8>,
    edges: Vec<u8>,
    indices: Vec<u8>,
    faces: Vec<u8>,
}
impl Geometry {
    fn panel(&mut self, name: &str, x: f32, y: f32, half: f32, base: f32, top: f32) {
        self.quad(
            name,
            1,
            [
                [x, y + half, base],
                [x, y + half, top],
                [x, y - half, top],
                [x, y - half, base],
            ],
        );
    }
    fn quad(&mut self, name: &str, plane: u8, points: [[f32; 3]; 4]) {
        let index = (self.faces.len() / 56) as u32;
        self.table.extend((self.names.len() as u32).to_le_bytes());
        self.names.extend(name.as_bytes());
        self.names.push(0);
        let mut texture = [0; 32];
        floats(&mut texture, 0, &[0.3; 3]);
        ints(&mut texture, 12, &[index, 128, 128, 128, 128]);
        self.textures.extend(texture);
        let mut info = [0; 72];
        let axis = if plane == 4 { 0 } else { 1 };
        floats(&mut info, axis * 4, &[1.]);
        floats(&mut info, 16 + (axis + 1) * 4, &[1.]);
        ints(&mut info, 68, &[index]);
        self.info.extend(info);
        for (i, p) in points.iter().enumerate() {
            self.points
                .extend(p.iter().copied().flat_map(f32::to_le_bytes));
            self.edges
                .extend(((index * 4) as u16 + i as u16).to_le_bytes());
            self.edges
                .extend(((index * 4) as u16 + (i as u16 + 1) % 4).to_le_bytes());
            self.indices.extend((index * 4 + i as u32).to_le_bytes());
        }
        let mut face = [0; 56];
        face[0] = plane;
        ints(&mut face, 4, &[index * 4]);
        face[8] = 4;
        face[10..12].copy_from_slice(&(index as u16).to_le_bytes());
        face[12..14].copy_from_slice(&(-1i16).to_le_bytes());
        ints(&mut face, 20, &[u32::MAX]);
        self.faces.extend(face);
    }
    fn bake(self, dst: &mut Vec<u8>) {
        for (id, data) in [
            (TEX_STRINGS, self.names),
            (TEX_TABLE, self.table),
            (TEXINFO, self.info),
            (TEXDATA, self.textures),
            (VERTICES, self.points),
            (EDGES, self.edges),
            (SURFEDGES, self.indices),
            (FACES_HDR, self.faces.clone()),
            (FACES, self.faces),
            (LIGHTING_HDR, vec![0; 4]),
        ] {
            lump(dst, id, &data);
        }
    }
}

pub(super) fn level() -> Vec<u8> {
    let mut dst = crate::test_level::floor();
    let mut room = Geometry::default();
    lump(&mut dst, ENTITIES, br#"
        {"classname" "worldspawn"}
        {"classname" "info_player_terrorist" "origin" "0 0 1"}
        {"classname" "func_areaportalwindow" "target" "gate" "FadeStartDist" "170" "FadeDist" "180" "TranslucencyLimit" "0"}
        {"classname" "func_brush" "targetname" "Gate" "model" "*1" "Solidity" "1"}
        {"classname" "prop_dynamic" "origin" "0 4096 80" "model" "models/hoop.mdl" "modelscale" "1.25"}
        {"classname" "env_laser" "origin" "-12 3978 80" "LaserTarget" "pin" "spawnflags" "1" "rendercolor" "12 255 48" "width" "5" "renderamt" "220"}
        {"classname" "info_target" "targetname" "Pin" "origin" "-12 4214 80"}
        {"classname" "color_correction" "origin" "-180 6144 80" "filename" "materials/grade.raw" "minfalloff" "5" "maxfalloff" "64" "maxweight" "1" "fadeInDuration" "0.5"}
        {"classname" "env_tonemap_controller" "targetname" "tone"}
        {"classname" "logic_auto" "OnMapSpawn" "tone,SetTonemapScale,0.75,0,-1"}
    "#);
    let mut leaves = [0; 112];
    leaves[26] = 1;
    lump(&mut dst, LEAVES, &leaves);
    room.quad(
        "floor",
        4,
        [
            [-700., -9400., 0.],
            [-700., 9400., 0.],
            [700., 9400., 0.],
            [700., -9400., 0.],
        ],
    );
    for center in [-6144., -4096., -2048., 0., 2048., 4096., 6144., 8192.] {
        for x in [-420., 420.] {
            room.panel("panels", x, center, 1024., 0., 216.);
            room.panel("shadow", x, center, 1024., 216., 246.);
            room.panel("trim", x, center, 1024., 246., 250.);
            room.panel("shadow", x, center, 1024., 250., 480.);
            for d in [-1., 1.] {
                room.panel(
                    "shadow",
                    x - x.signum() * 4.,
                    center + d * 192.,
                    16.,
                    0.,
                    216.,
                );
                room.panel(
                    "trim",
                    x - x.signum() * 5.,
                    center + d * 192.,
                    3.,
                    48.,
                    192.,
                );
            }
        }
        if center != 0. {
            for sign in [-1., 1.] {
                room.panel("shadow", 0., center + sign * 150., 5., 0., 172.);
                room.panel("trim", -1., center + sign * 150., 1., 0., 172.);
            }
            room.panel("shadow", 0., center, 155., 172., 181.);
        }
    }
    room.panel("window", 0., -2048., 145., 0., 172.);
    let disp = room.faces.len() / 56;
    room.panel("gravel", 0., -6144., 145., 0., 172.);
    room.faces[disp * 56 + 12..disp * 56 + 14].fill(0);
    let mut info = [0; 176];
    floats(&mut info, 0, &[0., -6144. + 145., 0.]);
    ints(&mut info, 20, &[3]);
    info[36..38].copy_from_slice(&(disp as u16).to_le_bytes());
    let mut grid = [0; 81 * 20];
    for i in 0..81 {
        floats(
            &mut grid,
            i * 20,
            &[-1., 0., 0., 0., 255. * (i % 9) as f32 / 8.],
        );
    }
    lump(&mut dst, DISP_INFO, &info);
    lump(&mut dst, DISP_VERTS, &grid);
    let count = room.faces.len() as u32 / 56;
    room.panel("shutter", 0., -4096., 145., 0., 172.);
    let mut models = [0; 96];
    floats(&mut models, 0, &[-700., -9400., -256., 700., 9400., 480.]);
    ints(&mut models, 36, &[u32::MAX, 0, count]);
    floats(&mut models, 48, &[-1., -4241., 0., 1., -3951., 172.]);
    ints(&mut models, 84, &[(-2i32) as u32, count, 1]);
    lump(&mut dst, MODELS, &models);
    room.bake(&mut dst);
    let mut props = [0; 20 + 140 + 60];
    ints(&mut props, 0, &[1]);
    props[4..8].copy_from_slice(b"prps");
    props[10] = 5;
    ints(&mut props, 12, &[dst.len() as u32 + 20, 200, 1]);
    props[24..39].copy_from_slice(b"models/hoop.mdl");
    ints(&mut props, 156, &[1]);
    floats(&mut props, 160, &[0., 2048., 80.]);
    props[191] = 1;
    floats(&mut props, 196, &[210., 240.]);
    floats(&mut props, 216, &[1.]);
    lump(&mut dst, GAME, &props);
    lump(&mut dst, PAK, &materials());
    dst
}
