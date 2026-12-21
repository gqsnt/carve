//! Download staging belongs to the cancellable loading worker. A remote
//! name is never a cache path. Cached artifacts are immutable by digest.
use crate::{
    cache::{Decoded, Reads},
    loading::{LoadProgress, Phase},
};
use anyhow::{Context, Result, ensure};
use carve_net::{Download, Format, Manifest, ServerInfo};
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File, OpenOptions},
    io::{Read, Write},
    net::IpAddr,
    path::{Path, PathBuf},
    time::Duration,
};
use ureq::{
    Agent,
    config::Config,
    http::Uri,
    tls::TlsConfig,
    unversioned::{
        resolver::{DefaultResolver, ResolvedSocketAddrs, Resolver},
        transport::{DefaultConnector, NextTimeout},
    },
};

#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct FastDl {
    pub enabled: bool,
    pub quota_mib: u32,
    pub allow_loopback: bool,
}
impl Default for FastDl {
    fn default() -> Self {
        Self {
            enabled: true,
            quota_mib: 2048,
            allow_loopback: false,
        }
    }
}

#[derive(Debug)]
struct PublicOnly(bool);
impl PublicOnly {
    fn permits(&self, addr: IpAddr) -> bool {
        let addr = addr.to_canonical();
        if addr.is_loopback() {
            return self.0;
        }
        match addr {
            IpAddr::V4(ip) => {
                let [a, b, c, _] = ip.octets();
                !ip.is_private()
                    && !ip.is_link_local()
                    && !ip.is_documentation()
                    && a != 0
                    && a < 224
                    && !(a == 100 && (64..128).contains(&b))
                    && !(a == 192 && ((b == 0 && c == 0) || (b == 88 && c == 99)))
                    && !(a == 198 && (18..20).contains(&b))
            }
            IpAddr::V6(ip) => {
                let [a, b, ..] = ip.segments();
                (0x2000..=0x3fff).contains(&a)
                    && a != 0x2002
                    && !(a == 0x2001 && (b <= 0x01ff || b == 0x0db8))
                    && a != 0x3fff
            }
        }
    }
}
impl Resolver for PublicOnly {
    fn resolve(
        &self,
        uri: &Uri,
        config: &Config,
        timeout: NextTimeout,
    ) -> std::result::Result<ResolvedSocketAddrs, ureq::Error> {
        // Check the actual addresses consumed by the connector. Never
        // validate one DNS answer and then connect using a second lookup.
        let addrs = DefaultResolver::default().resolve(uri, config, timeout)?;
        if addrs.is_empty() || addrs.iter().any(|a| !self.permits(a.ip())) {
            return Err(ureq::Error::HostNotFound);
        }
        Ok(addrs)
    }
}
#[expect(
    deprecated,
    reason = "CRV15 pins the ring provider. Rustls deprecates it for lacking post-quantum suites."
)]
fn agent(loopback: bool) -> Agent {
    let tls = TlsConfig::builder()
        .unversioned_rustls_crypto_provider(rustls::crypto::ring::default_provider().into())
        .build();
    let config = Agent::config_builder()
        .tls_config(tls)
        .proxy(None)
        .user_agent(concat!("carve-client/", env!("CARGO_PKG_VERSION")))
        .max_redirects(0)
        .timeout_resolve(Some(Duration::from_secs(3)))
        .timeout_connect(Some(Duration::from_secs(4)))
        .timeout_recv_response(Some(Duration::from_secs(10)))
        .timeout_per_read(Some(Duration::from_secs(5)))
        .build();
    Agent::with_parts(config, DefaultConnector::new(), PublicOnly(loopback))
}

struct Temp(PathBuf);
impl Drop for Temp {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}
fn transfer(
    input: impl Read,
    mut out: impl Write,
    file: &Download,
    progress: &LoadProgress,
    running: &impl Fn() -> bool,
) -> Result<()> {
    let mut hash = Sha256::new();
    let mut buf = [0; 32 * 1024];
    let mut input = input.take(file.bytes + 1);
    let mut total = 0;
    loop {
        ensure!(running(), "download cancelled");
        let n = input.read(&mut buf)?;
        if n == 0 {
            break;
        }
        total += n as u64;
        ensure!(total <= file.bytes, "FastDL size exceeded");
        hash.update(&buf[..n]);
        out.write_all(&buf[..n])?;
        progress.advance(n as u64);
    }
    ensure!(total == file.bytes, "FastDL incomplete body");
    ensure!(
        <[u8; 32]>::from(hash.finalize()) == file.sha256,
        "FastDL SHA-256 mismatch"
    );
    Ok(())
}
fn check(data: &mut Decoded, path: &Path, manifest: &Manifest, file: &Download) -> Result<()> {
    match file.format {
        Format::Bsp => {
            // The signed file SHA covers the whole package. The canonical
            // gameplay digest is checked with the selected hulls at load.
            carve_bsp::Bsp::open(path)?;
        }
        Format::CvmapVis => {
            let (scene, m) = Reads::visual(&mut data.reads.vis, path)?;
            let id = &m.identity;
            ensure!(
                id.provenance.distributable(&file.rights),
                "FastDL visual requires matching distributable provenance"
            );
            ensure!(
                id.content == manifest.content,
                "downloaded visual identity mismatch"
            );
            data.vis = Some(Box::new((scene, m)));
        }
        Format::CvmapSim => {
            use carve_bsp::collision::cooked;
            let (level, m) = Reads::simulation(&mut data.reads.sim, path)?;
            ensure!(
                matches!(m.provenance,cooked::Provenance::Distributable(ref s) if *s==file.rights),
                "FastDL simulation requires matching distributable provenance"
            );
            ensure!(
                level.collision.content == manifest.content,
                "downloaded simulation identity mismatch"
            );
            data.sim = Some(Box::new((level, m)));
        }
    }
    Ok(())
}
fn used(dir: &Path) -> Result<u64> {
    let mut size = 0u64;
    for entry in dir.read_dir()? {
        let entry = entry?;
        if entry.file_type()?.is_file() {
            size = size.saturating_add(entry.metadata()?.len());
        }
    }
    Ok(size)
}
fn cache_path(dir: &Path, file: &Download) -> PathBuf {
    dir.join(format!(
        "{}.{}",
        carve_sim::manifest::hex(file.sha256),
        file.format.extension()
    ))
}

/// Reserve the entire incoming set before staging its first file. Never
/// remove a mounted file, another member of this manifest, an unfinished
/// download, a symlink, or an unrecognized file in the cache directory.
fn make_room(dir: &Path, quota: u64, needed: u64, keep: &[&Path]) -> Result<()> {
    ensure!(needed <= quota, "FastDL cache quota exceeded");
    let mut total = used(dir)?;
    let limit = quota - needed;
    if total <= limit {
        return Ok(());
    }
    let mut candidates = Vec::new();
    let mut evictable = 0u64;
    for entry in dir.read_dir()? {
        let entry = entry?;
        let path = entry.path();
        if !entry.file_type()?.is_file()
            || !matches!(
                path.extension().and_then(|s| s.to_str()),
                Some("bsp" | "cvmap-sim" | "cvmap-vis")
            )
            || !path
                .file_stem()
                .and_then(|s| s.to_str())
                .is_some_and(|s| s.len() == 64 && s.bytes().all(|c| c.is_ascii_hexdigit()))
            || keep.iter().any(|k| k.file_name() == path.file_name())
        {
            continue;
        }
        let m = entry.metadata()?;
        candidates.push((m.modified()?, path, m.len()));
        evictable = evictable.saturating_add(m.len());
    }
    // A doomed transfer must not empty the rest of the cache.
    ensure!(
        total.saturating_sub(evictable) <= limit,
        "FastDL cache quota exceeded"
    );
    candidates.sort_unstable();
    for (_, path, len) in candidates {
        if total <= limit {
            break;
        }
        fs::remove_file(&path)?;
        total = total.saturating_sub(len);
    }
    Ok(())
}

struct Staged {
    temp: Option<Temp>,
    path: PathBuf,
}
impl Staged {
    fn commit(self) -> Result<PathBuf> {
        if let Some(t) = self.temp {
            fs::rename(&t.0, &self.path)?;
        }
        Ok(self.path)
    }
}
pub struct Ready {
    pub path: PathBuf,
    pub cooked: Option<PathBuf>,
    pub visual: Option<PathBuf>,
    pub(crate) data: Decoded,
}
pub(crate) struct Fetch<'a> {
    pub info: ServerInfo,
    pub manifest: &'a Manifest,
    pub mounted: &'a [PathBuf],
    pub progress: &'a LoadProgress,
}

/// Use the very same selection for staging and for progress. A matching
/// local BSP is never part of the transfer, even if the server advertises it.
fn selected(manifest: &Manifest, local: bool) -> Result<[Option<&Download>; 3]> {
    let find = |kind| manifest.files.iter().find(|f| f.format == kind);
    let visual = find(Format::CvmapVis);
    let simulation = find(Format::CvmapSim);
    let bsp = if local { None } else { find(Format::Bsp) };
    ensure!(
        local || bsp.is_some() || (visual.is_some() && simulation.is_some()),
        "This server needs a local CS:S map. Check maps_dir in client.toml."
    );
    Ok([visual, bsp, simulation])
}

impl FastDl {
    fn stage(
        &self,
        dir: &Path,
        file: &Download,
        progress: &LoadProgress,
        running: &impl Fn() -> bool,
    ) -> Result<Staged> {
        file.validate()?;
        ensure!(running(), "download cancelled");
        let digest = carve_sim::manifest::hex(file.sha256);
        let path = cache_path(dir, file);
        let quota = u64::from(self.quota_mib) << 20;
        ensure!(file.bytes <= quota, "FastDL cache quota exceeded");
        ensure!(!path.is_symlink(), "linked cache entry");
        if path.try_exists()? {
            ensure!(path.is_file(), "bad cache entry");
            progress.phase(Phase::Verifying);
            transfer(File::open(&path)?, std::io::sink(), file, progress, running)?;
            return Ok(Staged { temp: None, path });
        }
        ensure!(
            used(dir)?.saturating_add(file.bytes) <= quota,
            "FastDL cache quota exceeded"
        );
        let uri = file.url.parse::<Uri>()?;
        let authority = uri.authority().context("missing authority")?;
        ensure!(
            !authority.as_str().contains('@')
                && !file.url.contains(['#', '\\'])
                && uri.host().is_some(),
            "bad FastDL endpoint"
        );
        progress.phase(Phase::Downloading);
        let mut response = agent(self.allow_loopback).get(uri).call()?;
        ensure!(
            response.status() == 200,
            "FastDL rejected redirect or unexpected status"
        );
        if let Some(header) = response.headers().get("content-length") {
            ensure!(
                header.to_str()?.parse::<u64>()? == file.bytes,
                "FastDL size mismatch"
            );
        }
        ensure!(
            !response.headers().contains_key("content-encoding"),
            "unexpected transfer encoding"
        );
        let target = dir.join(format!(".{digest}.{}.part", std::process::id()));
        let mut f = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&target)?;
        let temp = Temp(target);
        transfer(
            response.body_mut().as_reader(),
            &mut f,
            file,
            progress,
            running,
        )?;
        progress.phase(Phase::Verifying);
        f.sync_all()?;
        drop(f);
        Ok(Staged {
            temp: Some(temp),
            path,
        })
    }
    pub(crate) fn fetch(
        &self,
        dir: &Path,
        local: Option<PathBuf>,
        job: Fetch<'_>,
        running: impl Fn() -> bool,
        current: impl FnOnce() -> Result<ServerInfo>,
    ) -> Result<Ready> {
        let Fetch {
            info,
            manifest,
            mounted,
            progress,
        } = job;
        ensure!(self.enabled, "FastDL disabled");
        ensure!(
            manifest.content == info.identity.content(),
            "invalid FastDL manifest identity"
        );
        // Only one loading task may reserve this process's cache quota.
        static RESERVE: std::sync::Mutex<()> = std::sync::Mutex::new(());
        let _reservation = RESERVE
            .try_lock()
            .map_err(|_| anyhow::anyhow!("FastDL cache busy"))?;
        fs::create_dir_all(dir)?;
        ensure!(!dir.is_symlink(), "linked FastDL cache");
        let files = selected(manifest, local.is_some())?;
        let total = files
            .iter()
            .flatten()
            .try_fold(0u64, |sum, f| sum.checked_add(f.bytes))
            .context("FastDL size overflow")?;
        let paths = files
            .iter()
            .flatten()
            .map(|f| cache_path(dir, f))
            .collect::<Vec<_>>();
        let mut needed = 0u64;
        for (f, path) in files.iter().flatten().zip(&paths) {
            f.validate()?;
            ensure!(!path.is_symlink(), "linked cache entry");
            if !path.try_exists()? {
                needed = needed.saturating_add(f.bytes);
            }
        }
        let keep = mounted
            .iter()
            .chain(&paths)
            .chain(&local)
            .map(PathBuf::as_path)
            .collect::<Vec<_>>();
        ensure!(running(), "download cancelled");
        make_room(dir, u64::from(self.quota_mib) << 20, needed, &keep)?;
        progress.begin(total);
        let [visual, bsp, simulation] = files;
        let mut data = Decoded::default();
        let mut checked = |file: &Download| -> Result<Staged> {
            let item = self.stage(dir, file, progress, &running)?;
            let path = item.temp.as_ref().map_or(&item.path, |t| &t.0);
            check(&mut data, path, manifest, file)?;
            Ok(item)
        };
        let vis = visual.map(&mut checked).transpose()?;
        let bsp = bsp.map(&mut checked).transpose()?;
        let sim = simulation.map(&mut checked).transpose()?;
        ensure!(running(), "download cancelled");
        let now = current()?;
        ensure!(
            running() && now.identity.same_gameplay(info.identity) && now.map == info.map,
            "map changed during download"
        );
        ensure!(
            used(dir)? <= u64::from(self.quota_mib) << 20,
            "FastDL cache quota exceeded"
        );
        // Hits count as recent only after verification and admission.
        for item in [&vis, &bsp, &sim]
            .into_iter()
            .flatten()
            .filter(|s| s.temp.is_none())
        {
            if let Ok(file) = OpenOptions::new().write(true).open(&item.path) {
                let _ = file.set_modified(std::time::SystemTime::now());
            }
        }
        let visual = vis.map(Staged::commit).transpose()?;
        let path = match (local, bsp) {
            (Some(p), _) => p,
            (_, Some(file)) => file.commit()?,
            _ => visual.clone().context("missing map")?,
        };
        Ok(Ready {
            path,
            cooked: sim.map(Staged::commit).transpose()?,
            visual,
            data,
        })
    }
}

#[cfg(test)]
mod tests;
