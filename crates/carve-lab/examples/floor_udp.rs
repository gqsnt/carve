//! Row 9. Independent UDP echo sockets with a copy-only control. No codecs.
use anyhow::{Context, Result, ensure};
use std::{
    hint::black_box,
    net::UdpSocket,
    thread,
    time::{Duration, Instant},
};

fn main() -> Result<()> {
    let mut args = std::env::args().skip(1);
    let n: usize = args.next().context("roster")?.parse()?;
    let rate = args.next().context("rate")?;
    let interval = Duration::from_nanos(match rate.as_str() {
        "66" => 15_000_000,
        "100" => 10_000_000,
        "128" => 7_812_500,
        _ => anyhow::bail!("rate"),
    });
    let null = args.next().as_deref() == Some("--null");
    ensure!((1..=512).contains(&n), "roster");
    let server = UdpSocket::bind("127.0.0.1:0")?;
    let socket = socket2::SockRef::from(&server);
    socket.set_recv_buffer_size(2 << 20)?;
    socket.set_send_buffer_size(2 << 20)?;
    let (rcv, snd) = (socket.recv_buffer_size()?, socket.send_buffer_size()?);
    ensure!(rcv >= n * 1024, "insufficient queue");
    let addr = server.local_addr()?;
    let limit = Some(Duration::from_secs(2));
    server.set_read_timeout(limit)?;
    let clients = (0..n)
        .map(|_| {
            let c = UdpSocket::bind("127.0.0.1:0")?;
            c.connect(addr)?;
            c.set_read_timeout(limit)?;
            Ok(c)
        })
        .collect::<Result<Vec<_>>>()?;
    let ticks = 64;
    let goal = ticks * n;
    let echo = thread::spawn(move || -> Result<()> {
        if !null {
            let mut bytes = [0; 160];
            for _ in 0..goal {
                let (len, src) = server.recv_from(&mut bytes)?;
                ensure!(len == bytes.len(), "short");
                server.send_to(&bytes, src)?;
            }
        }
        Ok(())
    });
    let mut copies = vec![[0u8; 160]; n];
    let mut received = 0;
    let mut latencies = vec![];
    let mut release = Instant::now();
    for tick in 0..ticks {
        thread::sleep(release.saturating_duration_since(Instant::now()));
        let start = Instant::now();
        for (i, c) in clients.iter().enumerate() {
            let mut bytes = [0x55; 160];
            bytes[..8].copy_from_slice(&((tick * n + i) as u64).to_le_bytes());
            if null {
                copies[i].copy_from_slice(black_box(&bytes));
            } else {
                ensure!(c.send(&bytes)? == bytes.len(), "short send");
            }
        }
        for (i, c) in clients.iter().enumerate() {
            let mut bytes = [0u8; 160];
            if null {
                bytes.copy_from_slice(black_box(&copies[i]));
            } else {
                ensure!(c.recv(&mut bytes)? == bytes.len(), "short echo");
            }
            ensure!(
                bytes[..8] == ((tick * n + i) as u64).to_le_bytes() && bytes[8..] == [0x55; 152],
                "echo mismatch"
            );
            received += 1;
        }
        latencies.push(start.elapsed().as_nanos());
        release += interval;
    }
    echo.join().ok().context("echo thread")??;
    ensure!(received == goal, "receipt");
    println!(
        "floor_udp local diagnostic receive={rcv} send={snd} null={null} n={n} rate={rate} packets={received} bytes={} batch_ns={latencies:?}",
        received * 160
    );
    Ok(())
}
