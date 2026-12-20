//! CRV20 authoritative content identity and activation epochs. All variable
//! state travels over reliable::Channel. A snapshot only names its generation.
use super::*;
use crate::codec::{Buffer, Reader};
use anyhow::{Context, Result, ensure};
use carve_sim::{
    ContentIdentity, Hash, MAX_RIGHTS, RulesManifest, Style,
    game::{CourseRules, Map},
};
use std::sync::Arc;

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Deserialize)]
#[serde(rename_all = "kebab-case")]
#[repr(u8)]
pub enum Format {
    Bsp = 0,
    CvmapSim = 1,
    CvmapVis = 2,
}
impl Format {
    pub fn extension(self) -> &'static str {
        match self {
            Self::Bsp => "bsp",
            Self::CvmapSim => "cvmap-sim",
            Self::CvmapVis => "cvmap-vis",
        }
    }
    pub fn limit(self) -> u64 {
        match self {
            Self::Bsp => 512 << 20,
            Self::CvmapSim => 128 << 20,
            Self::CvmapVis => 256 << 20,
        }
    }
}
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Download {
    pub format: Format,
    pub bytes: u64,
    pub sha256: Hash,
    pub url: String,
    pub rights: String,
}
impl Download {
    pub fn validate(&self) -> Result<()> {
        ensure!(
            (1..=self.format.limit()).contains(&self.bytes) && self.sha256 != [0; 32],
            "invalid download size or hash"
        );
        ensure!(
            !self.rights.trim().is_empty()
                && self.rights.len() <= MAX_RIGHTS
                && !self.rights.chars().any(char::is_control),
            "distributable provenance required"
        );
        ensure!(
            (self.url.starts_with("https://") || self.url.starts_with("http://"))
                && self.url.len() <= 1024
                && !self
                    .url
                    .chars()
                    .any(|c| c.is_control() || c.is_whitespace()),
            "bad artifact URL"
        );
        Ok(())
    }
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Manifest {
    pub content: ContentIdentity,
    pub course: Hash,
    pub rules: Hash,
    pub files: Vec<Download>,
}
impl Manifest {
    fn distinct(files: &[Download]) -> bool {
        files.len() <= 3
            && files
                .iter()
                .enumerate()
                .all(|(i, f)| files[..i].iter().all(|p| p.format != f.format))
    }
    pub fn encode(&self) -> Result<Arc<[u8]>> {
        let mut b = Buffer::<4096>::default();
        ensure!(Self::distinct(&self.files), "duplicate downloads");
        for file in &self.files {
            file.validate()?;
        }
        (|| {
            b.u8(1)?;
            for h in [
                &self.content.map_sha256,
                &self.content.supplement_sha256,
                &self.course,
                &self.rules,
            ] {
                b.bytes(h)?;
            }
            b.u8(self.files.len() as u8)?;
            for file in &self.files {
                b.u8(file.format as u8)?;
                b.u64(file.bytes)?;
                b.bytes(&file.sha256)?;
                b.u16(file.url.len() as u16)?;
                b.bytes(file.url.as_bytes())?;
                b.string(&file.rights)?;
            }
            Some(())
        })()
        .context("manifest size")?;
        Ok(Arc::from(b.0.as_slice()))
    }
    pub fn decode(bytes: &[u8]) -> Option<Self> {
        let mut r = Reader(bytes);
        (r.u8()? == 1).then_some(())?;
        let content = ContentIdentity {
            map_sha256: r.take(32)?.try_into().ok()?,
            supplement_sha256: r.take(32)?.try_into().ok()?,
        };
        let course = r.take(32)?.try_into().ok()?;
        let rules = r.take(32)?.try_into().ok()?;
        let count = r.u8()?;
        (count <= 3).then_some(())?;
        let mut files = vec![];
        for _ in 0..count {
            let format = match r.u8()? {
                0 => Format::Bsp,
                1 => Format::CvmapSim,
                2 => Format::CvmapVis,
                _ => return None,
            };
            let bytes = r.u64()?;
            let sha256 = r.take(32)?.try_into().ok()?;
            let len = r.u16()?;
            let url = std::str::from_utf8(r.take(len as usize)?).ok()?.to_string();
            let rights = r.string::<MAX_RIGHTS>()?.to_string();
            let f = Download {
                format,
                bytes,
                sha256,
                url,
                rights,
            };
            f.validate().ok()?;
            files.push(f);
        }
        (r.0.is_empty() && Self::distinct(&files)).then_some(Self {
            content,
            course,
            rules,
            files,
        })
    }
}
#[derive(Debug, Clone)]
pub struct ActiveCourse {
    pub tick: u32,
    pub rules: Arc<CourseRules>,
    pub manifest: RulesManifest,
}
impl ActiveCourse {
    pub fn new(tick: u32, physics: Physics, rules: Arc<CourseRules>) -> Self {
        Self {
            tick,
            manifest: RulesManifest {
                physics,
                style: Style::Normal,
                course: rules.wire_digest(),
            },
            rules,
        }
    }
    pub fn encode(&self) -> Arc<[u8]> {
        let mut data = self.tick.to_le_bytes().to_vec();
        data.extend(self.manifest.digest());
        data.extend(self.rules.encode());
        data.into()
    }
    pub fn decode(map: &Map, physics: Physics, bytes: &[u8]) -> Option<Self> {
        let mut r = Reader(bytes);
        let tick = r.u32()?;
        let digest = r.take(32)?;
        let course = Self::new(tick, physics, Arc::new(CourseRules::decode(map, r.0)?));
        (course.manifest.digest() == digest).then_some(course)
    }
    pub fn matches(&self, manifest: &Manifest) -> bool {
        self.manifest.digest() == manifest.rules && self.rules.wire_digest() == manifest.course
    }
}
