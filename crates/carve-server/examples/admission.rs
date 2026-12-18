//! B04. Time the two complete post-cookie server polls on loopback.
//! Each trial has a fresh Ed25519 credential, X25519 exchange and challenge.
//! Client work including signing, receiving, and acknowledgement is excluded.
use anyhow::{Context, Result, ensure};
use carve_db::Sqlite;
use carve_net::{
    Hello, MAX_PACKET,
    auth::{self, Initiator, Issuer},
    decode, encode,
};
use carve_server::{Arena, Server, ServerRuntime};
use carve_sim::Physics;
use ed25519_dalek::{Signature, VerifyingKey};
use sha2::{Digest, Sha256};
use std::{
    hint::black_box,
    net::UdpSocket,
    path::Path,
    time::{Duration, Instant},
};

fn main() -> Result<()> {
    let args: Vec<_> = std::env::args().skip(1).collect();
    ensure!(args.len() == 2, "admission MAP DB");
    let arena = Arena::load(Path::new(&args[0]), None, None)?;
    let physics = Physics::for_map(&arena.name);
    let mut server = Server::new(
        arena.clone(),
        physics,
        Box::new(Sqlite::open(Path::new(&args[1]))?),
    )?;
    let issuer = Issuer::generate()?;
    server.auth.allow_guest = false;
    server.auth.issuer = issuer.public_key();
    let mut service = ServerRuntime::single(server, "127.0.0.1:0".parse()?)?;
    let socket = UdpSocket::bind("127.0.0.1:0")?;
    socket.connect(service.local_addr()?)?;
    socket.set_read_timeout(Some(Duration::from_secs(2)))?;
    let mut buf = [0; MAX_PACKET];
    const WARM: u64 = 100;
    const TRIALS: u64 = 1000;
    let mut samples = Vec::with_capacity(TRIALS as usize);
    for nonce in 1..=TRIALS + WARM {
        let id = (nonce % 32 + 1) as i64;
        let name = format!("bench-{id:02}");
        let ticket = issuer.mint(id, "benchmark", &name, "dev", "carve", auth::now() + 600)?;
        // Pace loopback exchanges outside measured intervals.
        std::thread::sleep(Duration::from_millis(125));
        let hello = Hello::new(
            nonce,
            arena.identity,
            name.as_str().try_into().ok().context("long name")?,
        );
        let init = Initiator::new(hello)?;
        socket.send(&encode::hello(0, init.hello).context("hello")?)?;
        service.poll()?;
        let n = socket.recv(&mut buf)?;
        let echo = init
            .answer(&decode(&buf[..n]).context("cookie")?)
            .context("answer")?;
        socket.send(&echo)?;
        let start = Instant::now();
        service.poll()?;
        let exchange = start.elapsed();
        let n = socket.recv(&mut buf)?;
        let (_, mut client, join, _) = init.accept_hub(
            &buf[..n],
            service.local_addr()?,
            auth::Credentials {
                ticket: Some(&ticket),
                trust: &auth::HubTrust::Pinned(vec![service.public_key()]),
                resume: None,
            },
        )?;
        let sent = service.traffic().sent;
        socket.send(&client.seal(&join).context("join")?)?;
        let start = Instant::now();
        service.poll()?;
        let admit = start.elapsed();
        let stats = service.traffic();
        ensure!(
            stats.joined == nonce
                && stats.snapshots == nonce
                && stats.course_updates == nonce
                && stats.send_errors == 0
                && stats.invalid == 0,
            "admission failed {stats:?}"
        );
        for _ in sent..stats.sent {
            let n = socket.recv(&mut buf)?;
            client.open(&mut buf[..n]).context("invalid server reply")?;
        }
        let bye = encode::bye(client.token()).context("bye")?;
        socket.send(&client.seal(&bye).context("disconnect")?)?;
        service.poll()?;
        ensure!(service.landing().context("missing world")?.online() == 0);

        // Independently time just the client's exact possession signature,
        // with key parsing and hash construction outside this one interval.
        let proof = ticket.prove(client.challenge())?;
        let (cert, sig) = proof.split_last_chunk::<64>().context("signature")?;
        let (claims, _) = cert.split_last_chunk::<64>().context("issuer")?;
        let key = VerifyingKey::from_bytes(claims.last_chunk::<32>().context("key")?)?;
        let message = Sha256::new()
            .chain_update(b"carve/proof/v3\0")
            .chain_update(client.challenge())
            .chain_update(cert)
            .finalize();
        let signature = Signature::from_bytes(sig);
        let start = Instant::now();
        key.verify_strict(black_box(&message), black_box(&signature))?;
        let verify = start.elapsed();
        if nonce > WARM {
            samples.push([verify, exchange, admit, exchange + admit]);
        }
    }
    eprintln!(
        "{} dt_us={} backend={} loopback fresh_certificates={TRIALS} warmup={WARM}",
        arena.name,
        physics.rate.interval().as_micros(),
        service
            .landing_mut()
            .context("missing world")?
            .host
            .backend()
            .durability()
    );
    println!("single_ns,exchange_ns,join_ns,total_ns");
    for [v, x, j, a] in &samples {
        println!(
            "{},{},{},{}",
            v.as_nanos(),
            x.as_nanos(),
            j.as_nanos(),
            a.as_nanos()
        );
    }
    for (i, key) in ["verify_strict", "exchange", "admit", "post_cookie"]
        .iter()
        .enumerate()
    {
        samples.sort_unstable_by_key(|s| s[i]);
        let us = |p: usize| samples[(p * samples.len()).div_ceil(100) - 1][i].as_secs_f64() * 1e6;
        eprintln!(
            "{key} us p50={:.3} p95={:.3} p99={:.3}",
            us(50),
            us(95),
            us(99)
        );
    }
    Ok(())
}
