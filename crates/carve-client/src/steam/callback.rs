//! Single-use IPv4 loopback callback. No redirects, forms or cookies.
//! Only a matching state can finish a login. Never log the request URI.
use super::*;
use std::{
    io::{ErrorKind, Read, Write},
    net::{TcpListener, TcpStream},
    process::{Command, Stdio},
};
use ureq::http::Uri;

const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";

fn encode(bytes: &[u8]) -> String {
    let mut text = String::new();
    let (mut value, mut bits) = (0u16, 0);
    for &byte in bytes {
        value = (value << 8) | u16::from(byte);
        bits += 8;
        while bits >= 6 {
            bits -= 6;
            text.push(ALPHABET[((value >> bits) & 63) as usize] as char);
        }
    }
    if bits > 0 {
        text.push(ALPHABET[((value << (6 - bits)) & 63) as usize] as char);
    }
    text
}

fn decode(text: &str) -> Option<arrayvec::ArrayVec<u8, 512>> {
    if text.len() > 683 {
        return None;
    }
    let mut bytes = arrayvec::ArrayVec::new();
    let (mut value, mut bits) = (0u16, 0);
    for byte in text.bytes() {
        let n = ALPHABET.iter().position(|&b| b == byte)?;
        value = (value << 6) | n as u16;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            bytes.try_push((value >> bits) as u8).ok()?;
        }
    }
    (bits < 6 && (value & ((1 << bits) - 1)) == 0).then_some(bytes)
}

pub(crate) fn base(url: &str) -> Result<&str> {
    let url = url.trim_end_matches('/');
    ensure!(
        url.len() <= 512
            && url
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"-_.:/[]".contains(&c)),
        "Invalid sign-in URL"
    );
    let uri: Uri = url.parse().context("Invalid sign-in URL")?;
    let host = uri
        .host()
        .filter(|h| !h.is_empty())
        .context("Missing sign-in host")?;
    let authority = uri.authority().context("Missing sign-in host")?.as_str();
    let port = uri.port_u16().filter(|p| *p != 0);
    ensure!(
        authority == host || port.is_some_and(|p| format!("{host}:{p}") == authority),
        "Invalid sign-in port"
    );
    ensure!(
        uri.scheme_str() == Some("https")
            || (uri.scheme_str() == Some("http")
                && matches!(host, "127.0.0.1" | "[::1]")
                && port.is_some()),
        "Steam sign-in requires HTTPS or a loopback test server"
    );
    Ok(url)
}

pub(super) fn open(url: String) -> Result<()> {
    #[cfg(target_os = "macos")]
    let mut command = Command::new("open");
    #[cfg(windows)]
    let mut command = {
        let mut c = Command::new("rundll32");
        c.arg("url.dll,FileProtocolHandler");
        c
    };
    #[cfg(not(any(windows, target_os = "macos")))]
    let mut command = Command::new("xdg-open");
    let mut child = command
        .arg(url)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .context("Could not open your browser")?;
    // The launcher can outlive the browser interaction.
    thread::spawn(move || {
        let _ = child.wait();
    });
    Ok(())
}

fn escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
}

fn respond(mut stream: TcpStream, status: &str, message: &str) {
    let html = format!(
        "<!doctype html><meta charset=utf-8><title>Carve</title><p>{}</p>",
        escape(message)
    );
    let _ = stream.set_write_timeout(Some(Duration::from_secs(1)));
    let _ = stream.set_nonblocking(false);
    let _ = write!(
        stream,
        "HTTP/1.1 {status}\r\nContent-Type: text/html; charset=utf-8\r\nCache-Control: no-store\r\nReferrer-Policy: no-referrer\r\nContent-Security-Policy: default-src 'none'\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{html}",
        html.len()
    );
}

fn read<'a>(s: &mut TcpStream, buf: &'a mut [u8], stop: &Stop) -> Option<&'a str> {
    let until = Instant::now() + Duration::from_secs(5);
    s.set_read_timeout(Some(Duration::from_secs(5))).ok()?;
    s.set_nonblocking(true).ok()?;
    let mut len = 0;
    while len < buf.len() && Instant::now() < until && stop.running() {
        match s.read(&mut buf[len..]) {
            Ok(0) => break,
            Ok(n) => {
                len += n;
                if buf[..len].windows(4).any(|w| w == b"\r\n\r\n") {
                    let line = std::str::from_utf8(&buf[..len]).ok()?.lines().next()?;
                    let target = line
                        .strip_prefix("GET ")?
                        .strip_suffix(" HTTP/1.1")
                        .or_else(|| line.strip_prefix("GET ")?.strip_suffix(" HTTP/1.0"))?;
                    return target.strip_prefix("/callback?");
                }
            }
            Err(e) if e.kind() == ErrorKind::WouldBlock => thread::park_timeout(POLL),
            Err(e) if e.kind() == ErrorKind::Interrupted => continue,
            Err(_) => break,
        }
    }
    None
}

fn param<'a>(query: &'a str, key: &str) -> Option<&'a str> {
    let mut values = query
        .split('&')
        .filter_map(|s| s.split_once('='))
        .filter_map(|(k, v)| (k == key).then_some(v));
    let v = values.next()?;
    values.next().is_none().then_some(v)
}

pub(super) fn listen(
    base_url: &str,
    issuer: &str,
    dir: &Path,
    stop: &Stop,
    launch: impl FnOnce(String) -> Result<()>,
    tx: &mpsc::Sender<Result<Stage>>,
) -> Result<()> {
    let listener = TcpListener::bind("127.0.0.1:0")?;
    listener.set_nonblocking(true)?;
    let port = listener.local_addr()?.port();
    let (key, nonce) = Ticket::login_key()?;
    let state = encode(&nonce);
    let public = carve_sim::manifest::hex(key.verifying_key().to_bytes());
    let base = base(base_url)?;
    if !stop.running() {
        return Ok(());
    }
    launch(format!(
        "{base}/login?port={port}&state={state}&pubkey={public}"
    ))?;
    let mut buf = [0; 8192];
    while stop.running() {
        let (mut s, _) = match listener.accept() {
            Ok(pair) => pair,
            Err(e) if e.kind() == ErrorKind::WouldBlock => {
                thread::park_timeout(POLL);
                continue;
            }
            Err(e) if e.kind() == ErrorKind::Interrupted => continue,
            Err(e) => return Err(e.into()),
        };
        let Some(query) = read(&mut s, &mut buf, stop) else {
            respond(s, "404 Not Found", "Waiting for Steam.");
            continue;
        };
        if !param(query, "state").is_some_and(|v| auth::state_matches(&state, v)) {
            respond(s, "400 Bad Request", "Invalid sign-in state.");
            continue;
        }
        if let Some(reason) = param(query, "error") {
            let msg = if matches!(
                reason,
                "cancel" | "cancelled" | "canceled" | "access_denied"
            ) {
                "Steam sign-in cancelled".to_owned()
            } else if reason.len() <= 64
                && reason
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || b"-_".contains(&c))
            {
                format!("Steam sign-in failed ({reason})")
            } else {
                "Steam sign-in failed".to_owned()
            };
            respond(s, "200 OK", &msg);
            anyhow::bail!("{msg}");
        }
        let result = (|| {
            let cert = param(query, "cert")
                .and_then(decode)
                .context("Invalid Steam certificate")?;
            let (ticket, claim) =
                Ticket::from_issued(key, &cert, issuer, ISS, KID, AUD, auth::now())?;
            let (ack, done) = mpsc::channel();
            let stage = Stage::save(dir, ticket, claim, ack)?;
            tx.send(Ok(stage))
                .map_err(|_| anyhow::anyhow!("Steam sign-in cancelled"))?;
            loop {
                match done.recv_timeout(POLL) {
                    Ok(true) => {
                        return Ok(format!(
                            "Signed in to Carve as {}. You can close this tab.",
                            claim.display_name
                        ));
                    }
                    Err(mpsc::RecvTimeoutError::Timeout) if stop.running() => continue,
                    _ => break,
                }
            }
            anyhow::bail!("Steam sign-in cancelled")
        })();
        return match result {
            Ok(msg) => {
                respond(s, "200 OK", &msg);
                Ok(())
            }
            Err(e) => {
                respond(
                    s,
                    "400 Bad Request",
                    "Steam sign-in failed. Return to Carve to try again.",
                );
                Err(e)
            }
        };
    }
    anyhow::bail!("Steam sign-in timed out")
}

#[cfg(test)]
mod tests;
