use super::*;

fn ints(b: &mut [u8], start: usize, fields: &[u32]) {
    for (n, v) in fields.iter().enumerate() {
        let pos = start + 4 * n;
        b[pos..pos + 4].copy_from_slice(&v.to_le_bytes());
    }
}

fn fixture() -> (Vec<u8>, Vec<u8>, Vec<u8>) {
    let mut m = vec![0; 720];
    m[..4].copy_from_slice(b"IDST");
    ints(&mut m, 4, &[48, 123]);
    ints(&mut m, 76, &[720]);
    ints(&mut m, 204, &[1, 240, 1, 304, 1, 1, 308, 1, 312]);
    ints(&mut m, 240, &[420]);
    ints(&mut m, 304, &[666]);
    m[660..666].copy_from_slice(b"brick\0");
    m[666..672].copy_from_slice(b"test\\\0");
    ints(&mut m, 316, &[1, 1, 16]);
    ints(&mut m, 328 + 72, &[1, 148, 4, 0]);
    ints(&mut m, 476, &[0, 0, 4, 0]);
    let mut v = vec![0; 280];
    v[..4].copy_from_slice(b"IDSV");
    ints(&mut v, 4, &[4, 123, 1, 4]);
    ints(&mut v, 48, &[2, 64, 88]);
    ints(&mut v, 64, &[0, 2, 2, 0, 0, 2]);
    for (idx, [a, b]) in [[1_f32, 0.], [1., 1.], [0., 0.], [0., 1.]]
        .into_iter()
        .enumerate()
    {
        ints(&mut v, 88 + idx * 48 + 16, &[a.to_bits(), b.to_bits()]);
    }
    let mut x = vec![0; 169];
    ints(&mut x, 0, &[7, 0, 0, 3, 123, 1, 0, 1, 36]);
    ints(&mut x, 36, &[1, 8, 1, 8, 1, 12, 0, 1, 9]);
    ints(&mut x, 73, &[4, 52, 4, 88, 1, 25]);
    ints(&mut x, 98, &[4, 0, 4, 0]);
    x[116] = 2;
    for i in 0..4 {
        x[125 + 9 * i + 4] = i as u8;
        x[161 + 2 * i] = i as u8;
    }
    (m, v, x)
}
fn parse(m: &[u8], v: &[u8], x: &[u8]) -> Result<Studio> {
    decode(Record(m), Record(v), Record(x), &Assets::default())
}
#[test]
fn relative_mesh_offsets_absolute_search_paths_fixups_and_strips() -> Result<()> {
    let (m, v, x) = fixture();
    let model = parse(&m, &v, &x)?;
    assert_eq!(model.material(&model.meshes[0], 0), Some("test/brick"));
    assert_eq!(model.vertices[0].position, Vec3::ZERO);
    assert_eq!(model.vertices[3].position, Vec3::new(1., 1., 0.));
    assert_eq!(model.meshes[0].indices, [0, 1, 2, 2, 1, 3]);
    assert_eq!(model.meshes[0].bounds.max, Vec3::new(1., 1., 0.));
    Ok(())
}
#[test]
fn truncated_triplets_bad_fixups_and_bad_indices_are_rejected() {
    let (m, mut v, mut x) = fixture();
    for i in 0..m.len() {
        assert!(parse(&m[..i], &v, &x).is_err());
    }
    for i in 0..v.len() {
        assert!(parse(&m, &v[..i], &x).is_err());
    }
    for i in 0..x.len() {
        assert!(parse(&m, &v, &x[..i]).is_err());
    }
    ints(&mut v, 68, &[u32::MAX]);
    assert!(parse(&m, &v, &x).is_err());
    ints(&mut v, 68, &[2]);
    x[167] = 4;
    assert!(parse(&m, &v, &x).is_err());
    x[167] = 3;
    ints(&mut x, 16, &[124]);
    assert!(parse(&m, &v, &x).is_err());
}
#[test]
fn large_integer_uv_does_not_change_position_or_wrap_phase() -> Result<()> {
    let (m, mut v, x) = fixture();
    ints(&mut v, 88 + 40, &[1e32f32.to_bits()]);
    let model = parse(&m, &v, &x)?;
    assert_eq!(model.adjusted_uv, 1);
    assert_eq!(model.vertices[2].uv[0], 8388608.);
    ints(&mut v, 88 + 40, &[f32::NAN.to_bits()]);
    assert!(parse(&m, &v, &x).is_err());
    Ok(())
}
