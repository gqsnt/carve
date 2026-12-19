use super::*;
use crate::test_support::{ints, studio as fixture};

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
