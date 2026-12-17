//! A VFY3 signature covers one canonical, uncompressed byte string.
//! Its local IDs are physically absent. The trusted key must come from
//! outside the file. Recompression cannot change what was signed.
use super::*;
use carve_db::{Principal, archive::Ranked, blob};
use carve_net::auth::ServerKey;

pub struct Portable {
    pub subject: Principal,
    pub signer: Hash,
    /// MapId(0) and AccountId(0) mean unbound in this database.
    pub verification: Verification,
}

pub fn export_proof(record: &Ranked, server: &ServerKey) -> Result<Vec<u8>> {
    record.subject.validate()?;
    let map = Map::compile(carve_bsp::collision::cooked::decode(&record.revision)?.0)?;
    let raw = blob::unpack_inputs(&record.data)?;
    ensure!(
        raw.starts_with(b"LCL1"),
        "captures before schema 8 lack an issuer binding"
    );
    let mut r = Reader(&raw);
    let parsed = header(&map, &mut r)?;
    ensure!(
        record.run == parsed.run && record.splits == parsed.splits,
        "durable result differs from capture"
    );
    let pos = 4 + parsed.local_ids;
    replay_stream(&map, None, &mut r, parsed)?;
    let mut signed = Vec::with_capacity(raw.len() + 352);
    signed.extend_from_slice(b"VFY3");
    signed.extend_from_slice(&server.public());
    for text in [
        &record.subject.issuer,
        &record.subject.provider,
        &record.subject.subject,
    ] {
        signed.push(text.len().try_into()?);
        signed.extend_from_slice(text.as_bytes());
    }
    signed.extend_from_slice(&raw[4..pos]);
    signed.extend_from_slice(&raw[pos + 16..]);
    signed.extend_from_slice(&server.sign_proof(&signed));
    blob::pack_inputs(&signed)
}

pub fn verify_proof(map: &Map, bytes: &[u8], trusted: Hash) -> Result<Portable> {
    let raw = blob::unpack_inputs(bytes)?;
    let (signed, sig) = raw.split_last_chunk::<64>().context("missing signature")?;
    let mut r = Reader(signed);
    ensure!(r.bytes(4)? == b"VFY3", "expected a portable VFY3");
    ensure!(r.array::<32>()? == trusted, "untrusted proof signer");
    ServerKey::verify_proof(trusted, signed, sig)?;
    let mut field = || -> Result<&str> {
        let n = usize::from(r.u8()?);
        Ok(std::str::from_utf8(r.bytes(n)?)?)
    };
    let subject = Principal::new(field()?, field()?, field()?)?;
    let parsed = body(map, &mut r, true, true)?;
    let verification = replay_stream(map, None, &mut r, parsed)?;
    Ok(Portable {
        subject,
        signer: trusted,
        verification,
    })
}
