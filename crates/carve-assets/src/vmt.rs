//! Static material parameters, including recursively patched materials.
//! A material can only reference a normalized path inside an archive.
use crate::{Assets, normalize};
use anyhow::{Context, Result, bail, ensure};
use std::collections::BTreeMap;

const MAX_TEXT: usize = 256 * 1024;
type Fields = BTreeMap<String, String>;

struct Tokens<'a> {
    s: &'a str,
    left: usize,
    repaired: bool,
}
impl<'a> Tokens<'a> {
    fn next(&mut self) -> Result<Option<&'a str>> {
        loop {
            self.s = self
                .s
                .trim_start_matches(|c: char| c.is_ascii_whitespace() || c == '\u{feff}');
            if let Some(t) = self.s.strip_prefix("//") {
                self.s = t.split_once(['\r', '\n']).map_or("", |(_, rest)| rest);
            } else if let Some(t) = self.s.strip_prefix("/*") {
                self.s = t.split_once("*/").context("unfinished material comment")?.1;
            } else {
                break;
            }
        }
        let Some(&first) = self.s.as_bytes().first() else {
            return Ok(None);
        };
        self.left = self.left.checked_sub(1).context("material token budget")?;
        let token = match first {
            b'"' => {
                let (v, rest) = self.s[1..]
                    .split_once('"')
                    .context("unclosed material string")?;
                self.s = rest;
                v
            }
            b'{' | b'}' => {
                let (v, rest) = self.s.split_at(1);
                self.s = rest;
                v
            }
            _ => {
                let len = self
                    .s
                    .find(|c: char| c.is_ascii_whitespace() || matches!(c, '{' | '}' | '"'))
                    .unwrap_or(self.s.len());
                ensure!(len > 0, "invalid material token");
                let (v, mut rest) = self.s.split_at(len);
                // Old exports occasionally leave the trailing quote on a
                // bare token. Only accept one at an unambiguous line end.
                if let Some(after) = rest.strip_prefix('"')
                    && after
                        .trim_start_matches([' ', '\t'])
                        .starts_with(['\r', '\n'])
                {
                    rest = after;
                    self.repaired = true;
                }
                self.s = rest;
                v
            }
        };
        ensure!(token.len() <= 4096, "material token too long");
        Ok(Some(token))
    }
    fn value(&mut self) -> Result<&'a str> {
        self.next()?.context("unexpected end of material")
    }
}

#[derive(Default, Debug)]
struct Definition {
    implicit_close: bool,
    repaired: bool,
    shader: String,
    fields: Fields,
    insert: Fields,
    replace: Fields,
}

#[derive(Clone, Copy)]
enum Group {
    Root,
    Insert,
    Replace,
    Skip,
}

fn block(tokens: &mut Tokens<'_>, d: &mut Definition, group: Group, depth: u8) -> Result<()> {
    ensure!(depth <= 16, "material nesting limit");
    loop {
        let Some(key) = tokens.next()? else {
            // Some old material exports end after the last complete pair
            // or proxy group without a final brace. Only close the root.
            ensure!(
                depth == 0 && !d.fields.is_empty(),
                "unfinished material group"
            );
            d.implicit_close = true;
            return Ok(());
        };
        if key == "}" {
            return Ok(());
        }
        if key.starts_with('[') && key.ends_with(']') {
            continue;
        }
        let lowered = key.trim().to_ascii_lowercase();
        // Keep a quoted boolean pair together. Other incomplete values
        // remain errors, including unclosed strings and patch includes.
        let (key, value) = if let Some((field, v @ ("0" | "1"))) = lowered.split_once(' ')
            && field.starts_with('$')
        {
            tokens.repaired = true;
            (field, v)
        } else {
            (lowered.as_str(), tokens.value()?)
        };

        if value == "{" {
            let nested = if matches!(group, Group::Root) {
                match key {
                    "insert" => Group::Insert,
                    "replace" => Group::Replace,
                    ">=dx90" | "dx90" | "dx9" | "dx9_0" | "lightmappedgeneric_dx9" => Group::Root,
                    _ => Group::Skip,
                }
            } else {
                Group::Skip
            };
            block(tokens, d, nested, depth + 1)?;
            continue;
        }
        ensure!(value != "}", "missing value for {key}");
        let target = match group {
            Group::Root => &mut d.fields,
            Group::Insert => &mut d.insert,
            Group::Replace => &mut d.replace,
            Group::Skip => continue,
        };
        if key.starts_with(['$', '%']) || key == "include" || key.starts_with("srgb?$") {
            target.insert(key.to_owned(), value.trim().to_owned());
        }
    }
}

fn parse(data: &[u8]) -> Result<Definition> {
    ensure!(data.len() <= MAX_TEXT, "oversized material");
    let text = String::from_utf8_lossy(data.split(|&v| v == 0).next().unwrap_or_default());
    let mut tokens = Tokens {
        s: &text,
        left: 16384,
        repaired: false,
    };
    let shader = tokens.value()?.trim().to_ascii_lowercase();
    ensure!(
        !shader.is_empty() && shader.len() <= 128 && tokens.value()? == "{",
        "invalid shader header"
    );
    let mut d = Definition {
        shader,
        ..Definition::default()
    };
    block(&mut tokens, &mut d, Group::Root, 0)?;
    d.repaired = tokens.repaired;
    Ok(d)
}

fn path(raw: &str, ext: &str) -> Option<String> {
    // Hammer can emit a leading separator relative to materials/.
    // Never pass that directly to archive lookups or filesystem APIs.
    let s = normalize(raw.strip_prefix(['/', '\\']).unwrap_or(raw))?;
    let v = s.strip_prefix("materials/").unwrap_or(&s);
    let name = v.strip_suffix(ext).unwrap_or(v);
    if name.is_empty() || name.starts_with(['$', '%']) || name.starts_with("_rt_") {
        return None;
    }
    Some(format!("materials/{name}{ext}"))
}

pub fn texture_path(raw: &str) -> Option<String> {
    path(raw, ".vtf")
}
pub fn material_path(raw: &str) -> Option<String> {
    path(raw, ".vmt")
}

fn resolve(
    load: &mut impl FnMut(&str) -> Result<Option<Vec<u8>>>,
    key: &str,
    seen: &mut Vec<String>,
    budget: &mut usize,
) -> Result<Option<Definition>> {
    ensure!(
        seen.len() < 8 && !seen.iter().any(|k| k == key),
        "cyclic or deep material patch"
    );
    let Some(data) = load(key)? else {
        return Ok(None);
    };
    *budget = budget
        .checked_sub(data.len())
        .context("material patch budget")?;
    let mut d = parse(&data)?;
    if d.shader == "patch" {
        seen.push(key.into());
        let target = d
            .fields
            .remove("include")
            .and_then(|x| material_path(&x))
            .context("missing or invalid patch include")?;
        let Some(mut parent) = resolve(load, &target, seen, budget)? else {
            bail!("missing patch parent {target}");
        };
        for (k, v) in d.insert {
            parent.fields.entry(k).or_insert(v);
        }
        parent.implicit_close |= d.implicit_close;
        parent.repaired |= d.repaired;
        parent.fields.extend(d.replace);
        parent.fields.extend(d.fields);
        return Ok(Some(parent));
    }
    Ok(Some(d))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Shader {
    #[default]
    Lightmapped,
    Unlit,
    Blend,
    Water,
    Glass,
    Sky,
    Vertex,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Alpha {
    #[default]
    Opaque,
    Cutout,
    Blend,
    Add,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Transform(pub [[f32; 3]; 2]);
impl Default for Transform {
    fn default() -> Self {
        Self([[1., 0., 0.], [0., 1., 0.]])
    }
}
impl Transform {
    pub fn apply(self, uv: [f32; 2]) -> [f32; 2] {
        self.0.map(|[a, b, c]| a * uv[0] + b * uv[1] + c)
    }
    fn parse(s: &str) -> Option<Self> {
        let mut words = s.split_ascii_whitespace();
        let mut center = [0.5; 2];
        let mut scale = [1.; 2];
        let mut shift = [0.; 2];
        let mut angle = 0_f32;
        while let Some(key) = words.next() {
            let mut num = || words.next()?.parse::<f32>().ok().filter(|v| v.abs() < 1e6);
            match key.to_ascii_lowercase().as_str() {
                "center" => center = [num()?, num()?],
                "scale" => scale = [num()?, num()?],
                "rotate" => angle = num()?,
                "translate" => shift = [num()?, num()?],
                _ => return None,
            }
        }
        let (s, c) = angle.to_radians().sin_cos();
        let (a, b, d, e) = (c * scale[0], -s * scale[1], s * scale[0], c * scale[1]);
        Some(Self([
            [a, b, center[0] + shift[0] - a * center[0] - b * center[1]],
            [d, e, center[1] + shift[1] - d * center[0] - e * center[1]],
        ]))
    }
}

fn color(v: &str) -> Option<[f32; 3]> {
    let bytes = v.starts_with('{');
    let mut nums = v
        .trim_matches(['[', ']', '{', '}'])
        .split_ascii_whitespace();
    let mut channel = || {
        let value = nums.next()?.parse::<f32>().ok()?;
        if !value.is_finite() {
            return None;
        }
        Some(if bytes {
            (value / 255.).clamp(0., 1.).powf(2.2)
        } else {
            value.clamp(0., 16.)
        })
    };
    Some([channel()?, channel()?, channel()?])
}
#[derive(Debug, Clone)]
pub struct Material {
    pub implicit_close: bool,
    pub repaired: bool,
    pub shader: Shader,
    pub base: Option<String>,
    pub second: Option<String>,
    pub transform: Transform,
    pub second_transform: Transform,
    pub tint: [f32; 4],
    pub alpha: Alpha,
    pub cutoff: f32,
    pub self_illum: bool,
    pub double_sided: bool,
    pub no_draw: bool,
    pub no_fog: bool,
    pub fog_color: Option<[f32; 3]>,
    pub fog_end: Option<f32>,
    pub refract_tint: Option<[f32; 3]>,
    pub refract_amount: Option<f32>,
    pub above_water: bool,
    pub frame: u16,
}

impl Material {
    fn from(d: Definition) -> Self {
        let f = d.fields;
        let get = |k: &str| f.get(k).map(String::as_str);
        let on = |k: &str| get(k).is_some_and(|v| matches!(v, "1" | "1.0" | "true" | "True"));
        let unit = |k: &str, default: f32| {
            get(k)
                .and_then(|v| v.parse::<f32>().ok())
                .filter(|v| v.is_finite())
                .unwrap_or(default)
                .clamp(0., 1.)
        };
        let shader = match d.shader.as_str() {
            "water" | "water_dx90" | "refract" if d.shader != "refract" || on("$abovewater") => {
                Shader::Water
            }
            "refract" | "windowimposter" | "glass" | "reflectiveglass" => Shader::Glass,
            "unlitgeneric" | "unlittwotexture" | "sprite" | "unlitgeneric_dx9" => Shader::Unlit,
            "worldvertextransition" | "lightmapped_4wayblend" => Shader::Blend,
            "vertexlitgeneric" | "vertexlitgeneric_dx9" => Shader::Vertex,
            "sky" | "sky_dx9" => Shader::Sky,
            _ => Shader::Lightmapped,
        };
        // Resolve conditional colours after patch inheritance, regardless of key order.
        let rgb = |conditional: &str, base: &str| {
            get(conditional)
                .and_then(color)
                .or_else(|| get(base).and_then(color))
        };
        let c = rgb("srgb?$color", "$color").unwrap_or([1.; 3]);
        let m = rgb("srgb?$color2", "$color2").unwrap_or([1.; 3]);
        let opacity = unit("$alpha", 1.);
        let alpha = if on("$additive") {
            Alpha::Add
        } else if on("$alphatest") {
            Alpha::Cutout
        } else if on("$translucent")
            || opacity < 1.
            || matches!(shader, Shader::Water | Shader::Glass)
        {
            Alpha::Blend
        } else {
            Alpha::Opaque
        };
        let transform = get("$basetexturetransform")
            .and_then(Transform::parse)
            .unwrap_or_default();
        Self {
            shader,
            implicit_close: d.implicit_close,
            repaired: d.repaired,
            base: get("$basetexture")
                .or_else(|| get("$hdrbasetexture"))
                .and_then(texture_path),
            second: get("$basetexture2").and_then(texture_path),
            transform,
            second_transform: get("$basetexturetransform2")
                .and_then(Transform::parse)
                .unwrap_or(transform),
            tint: [c[0] * m[0], c[1] * m[1], c[2] * m[2], opacity],
            alpha,
            cutoff: unit("$alphatestreference", 0.5),
            self_illum: on("$selfillum"),
            double_sided: on("$nocull"),
            no_draw: on("$no_draw") || on("$nodraw") || on("%compilenodraw"),
            no_fog: on("$nofog"),
            fog_color: rgb("srgb?$fogcolor", "$fogcolor"),
            refract_tint: rgb("srgb?$refracttint", "$refracttint"),
            refract_amount: get("$refractamount")
                .and_then(|v| v.parse::<f32>().ok())
                .filter(|v| v.is_finite())
                .map(|v| v.clamp(0., 1.)),
            above_water: unit("$abovewater", 1.) != 0.,
            fog_end: get("$fogend")
                .and_then(|v| v.parse::<f32>().ok())
                .filter(|v| v.is_finite() && *v > 0.),
            frame: get("$frame").and_then(|v| v.parse().ok()).unwrap_or(0),
        }
    }
}

impl Default for Material {
    fn default() -> Self {
        Self::from(Definition::default())
    }
}

impl Assets {
    pub fn material(&mut self, raw: &str) -> Result<Option<Material>> {
        let name = material_path(raw).context("invalid material path")?;
        let mut budget = MAX_TEXT * 2;
        let result = resolve(
            &mut |path| self.load(path, MAX_TEXT),
            &name,
            &mut Vec::new(),
            &mut budget,
        )
        .with_context(|| name.clone())?;
        Ok(result.map(Material::from))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn patched_water_prefers_srgb_and_preserves_underside() -> Result<()> {
        let mut budget = MAX_TEXT;
        let parent=br#"Water { "sRGB?$fogcolor" "{120 200 255}" "$fogcolor" "{255 255 255}" "$refracttint" "[.9 .9 .9]" "$fogend" "3500" }"#;
        let top = Material::from(parse(parent)?);
        assert!(top.above_water);
        assert_eq!(top.fog_color, color("{120 200 255}"));
        let mut load = |path: &str| {
            Ok(Some(if path == "materials/top.vmt" {
                parent.to_vec()
            } else {
                br#"Patch { include "top" replace { "$abovewater" 0 "srgb?$color" "[.5 .5 .5]" } }"#
                    .to_vec()
            }))
        };
        let m = Material::from(
            resolve(&mut load, "patch", &mut vec![], &mut budget)?.context("water")?,
        );
        assert!(!m.above_water);
        assert_eq!(m.shader, Shader::Water);
        assert_eq!(m.fog_end, Some(3500.));
        assert_eq!(m.fog_color, top.fog_color);
        assert_eq!(m.refract_tint, Some([0.9; 3]));
        assert_eq!(m.tint, [0.5, 0.5, 0.5, 1.]);
        let bad = Material::from(parse(
            br#"Water { "$fogend" NaN "$fogcolor" "[0 0 1]" "srgb?$fogcolor" "broken" }"#,
        )?);
        assert_eq!(bad.fog_end, None);
        assert_eq!(bad.fog_color, Some([0., 0., 1.]));
        Ok(())
    }
    #[test]
    fn resolves_patches_and_ignores_nested_proxy_fields() -> Result<()> {
        let mut load = |path: &str| -> Result<Option<Vec<u8>>> {
            Ok(match path {
                "materials/test.vmt" => Some(
                    br#"Patch { "include" "Materials\Parent.vmt"
                     "insert" { "$alpha" "0.5" "$basetexture" "keep_original" }
                     "replace" { "$color" "{255 0 0}" }
                }"#
                    .to_vec(),
                ),
                "materials/parent.vmt" => Some(
                    br#"// nested comments and proxies
                "LightmappedGeneric"
                {
                    /* abc */ "$BASEtexture" "Brick\Red"
                    $color "[0.4 0.5 0.6]"
                    proxies { patch { $basetexture "wrong" } }
                }"#
                    .to_vec(),
                ),
                _ => None,
            })
        };
        let mut budget = MAX_TEXT;
        let params = resolve(&mut load, "materials/test.vmt", &mut vec![], &mut budget)?
            .context("missing material")?;
        let m = Material::from(params);
        assert_eq!(m.tint, [1., 0., 0., 0.5]);
        assert_eq!(m.alpha, Alpha::Blend);
        assert_eq!(m.base.as_deref(), Some("materials/brick/red.vtf"));
        Ok(())
    }
    #[test]
    fn root_relative_is_archive_local_and_repairs_are_narrow() -> Result<()> {
        assert_eq!(
            material_path("/tile").as_deref(),
            Some("materials/tile.vmt")
        );
        for bad in ["//share/path", "/../file", "/a/../../b", "/D:/test", "/"] {
            assert!(material_path(bad).is_none());
        }
        let d = parse(
            br#"lit { "$basetexture" test/brush"
            "$opaque 1"
            "$model "1"
        }"#,
        )?;
        assert!(d.repaired);
        assert_eq!(d.fields["$opaque"], "1");
        assert_eq!(d.fields["$model"], "1");
        assert_eq!(d.fields["$basetexture"], "test/brush");
        assert!(parse(br#"lit { "$basetexture" "no close }"#).is_err());
        assert!(parse(br#"lit { "$bad value" }"#).is_err());
        Ok(())
    }
    #[test]
    fn limits_and_transform() {
        let mut read = |_: &str| -> Result<Option<Vec<u8>>> {
            Ok(Some(br#"patch { include "loop" }"#.to_vec()))
        };
        let mut budget = MAX_TEXT;
        assert!(resolve(&mut read, "materials/loop.vmt", &mut vec![], &mut budget).is_err());
        assert!(parse(br#"patch { "x" "broken"#).is_err());
        assert!(parse(br#"unlit { "$model" 1 proxies { "#).is_err());
        assert!(
            parse(br#"unlit { "$model" 1 proxies { }"#)
                .unwrap()
                .implicit_close
        );
        assert!(parse(format!("x {{ {}", "nest { ".repeat(30)).as_bytes()).is_err());
        assert!(texture_path("../../escape").is_none());
        let t = Transform::parse("center 0 0 scale 1 2 rotate 90 translate 2 3").unwrap();
        let uv = t.apply([1., 2.]);
        assert!((uv[0] + 2.).abs() < 1e-5 && (uv[1] - 4.).abs() < 1e-5);
        assert!(Transform::parse("scale NaN 1").is_none());
    }
}
