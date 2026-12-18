//! Adapt the PostgreSQL socket directly to rustls. The only plaintext
//! transport is an explicit list of local Unix socket directories.
use anyhow::{Context as _, Result, ensure};
use postgres::{
    Client, Config,
    config::{Host, SslMode, SslNegotiation},
};
use rustls::{
    ClientConfig, ClientConnection, RootCertStore,
    pki_types::{CertificateDer, ServerName, pem::PemObject},
};
use std::{
    future::{Future, poll_fn},
    io::{self, Read, Write},
    pin::Pin,
    sync::Arc,
    task::{Context, Poll, ready},
    time::Duration,
};
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio_postgres::{
    Socket,
    tls::{ChannelBinding, MakeTlsConnect, TlsConnect, TlsStream},
};

pub(super) fn connect(config: &mut Config) -> Result<Client> {
    let hosts = config.get_hosts();
    ensure!(!hosts.is_empty(), "explicit PostgreSQL host required");
    // hostaddr overrides host at dial time, even if host looks like a path.
    #[cfg(unix)]
    if hosts.iter().all(|h| matches!(h, Host::Unix(_))) {
        ensure!(
            config.get_hostaddrs().is_empty(),
            "socket DSN cannot override hostaddr"
        );
        return Ok(config.connect(postgres::NoTls)?);
    }
    ensure!(
        hosts
            .iter()
            .all(|h| matches!(h, Host::Tcp(name) if !name.is_empty())),
        "expected TCP hostnames or Unix sockets"
    );
    ensure!(
        config.get_ssl_mode() != SslMode::Disable,
        "PostgreSQL TCP requires verified TLS"
    );
    // Prefer would otherwise allow a plaintext fallback before the handshake.
    config.ssl_mode(SslMode::Require);
    let mut roots = RootCertStore::empty();
    if let Some(path) = std::env::var_os("CARVE_PG_SSLROOTCERT") {
        for cert in CertificateDer::pem_file_iter(path).context("open CARVE_PG_SSLROOTCERT")? {
            roots.add(cert?)?;
        }
        ensure!(
            !roots.is_empty(),
            "no CA certificates in CARVE_PG_SSLROOTCERT"
        );
    } else {
        roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
    }
    // The dependency closure admits just the ring provider.
    #[expect(
        deprecated,
        reason = "The PG transport pins ring without post-quantum suites"
    )]
    let mut tls =
        ClientConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider()))
            .with_safe_default_protocol_versions()?
            .with_root_certificates(roots)
            .with_no_client_auth();
    if config.get_ssl_negotiation() == SslNegotiation::Direct {
        tls.alpn_protocols.push(b"postgresql".to_vec());
    }
    Ok(config.connect(Verified(Arc::new(tls)))?)
}

struct Verified(Arc<ClientConfig>);
struct Handshake(ClientConnection);
struct Stream {
    socket: Socket,
    tls: ClientConnection,
}

impl MakeTlsConnect<Socket> for Verified {
    type Stream = Stream;
    type TlsConnect = Handshake;
    type Error = io::Error;

    fn make_tls_connect(&mut self, domain: &str) -> io::Result<Handshake> {
        let name = ServerName::try_from(domain.to_owned()).map_err(io::Error::other)?;
        ClientConnection::new(self.0.clone(), name)
            .map(Handshake)
            .map_err(io::Error::other)
    }
}

impl TlsConnect<Socket> for Handshake {
    type Stream = Stream;
    type Error = io::Error;
    type Future = Pin<Box<dyn Future<Output = io::Result<Stream>> + Send>>;

    fn connect(self, socket: Socket) -> Self::Future {
        Box::pin(async move {
            let mut stream = Stream {
                socket,
                tls: self.0,
            };
            let handshake = poll_fn(|cx| {
                loop {
                    ready!(stream.drain(cx))?;
                    if !stream.tls.is_handshaking() {
                        return Poll::Ready(Ok::<_, io::Error>(()));
                    }
                    ready!(stream.receive(cx))?;
                }
            });
            tokio::time::timeout(Duration::from_secs(3), handshake).await??;
            Ok(stream)
        })
    }
}

impl TlsStream for Stream {
    fn channel_binding(&self) -> ChannelBinding {
        ChannelBinding::none()
    }
}

// One socket poll per Read/Write. Tokio registers the waker before
// returning Pending. Do not retry WouldBlock within the same poll.
struct Wire<'a, 'b>(&'a mut Socket, &'a mut Context<'b>);

impl Read for Wire<'_, '_> {
    fn read(&mut self, dest: &mut [u8]) -> io::Result<usize> {
        let mut buf = ReadBuf::new(dest);
        match Pin::new(&mut *self.0).poll_read(self.1, &mut buf) {
            Poll::Ready(result) => result.map(|()| buf.filled().len()),
            Poll::Pending => Err(io::ErrorKind::WouldBlock.into()),
        }
    }
}

impl Write for Wire<'_, '_> {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        match Pin::new(&mut *self.0).poll_write(self.1, data) {
            Poll::Ready(result) => result,
            Poll::Pending => Err(io::ErrorKind::WouldBlock.into()),
        }
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(()) // Socket has no write buffer.
    }
}

fn polled<T>(result: io::Result<T>) -> Poll<io::Result<T>> {
    match result {
        Err(err) if err.kind() == io::ErrorKind::WouldBlock => Poll::Pending,
        other => Poll::Ready(other),
    }
}

impl Stream {
    fn drain(&mut self, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        while self.tls.wants_write() {
            if ready!(polled(self.tls.write_tls(&mut Wire(&mut self.socket, cx))))? == 0 {
                return Poll::Ready(Err(io::ErrorKind::WriteZero.into()));
            }
        }
        Poll::Ready(Ok(()))
    }

    fn receive(&mut self, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        if ready!(polled(self.tls.read_tls(&mut Wire(&mut self.socket, cx))))? == 0 {
            return Poll::Ready(Err(io::ErrorKind::UnexpectedEof.into()));
        }
        self.tls.process_new_packets().map_err(io::Error::other)?;
        Poll::Ready(Ok(()))
    }
}

impl AsyncRead for Stream {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        if buf.remaining() == 0 {
            return Poll::Ready(Ok(()));
        }
        loop {
            if let Poll::Ready(n) = polled(self.tls.reader().read(buf.initialize_unfilled())) {
                buf.advance(n?);
                return Poll::Ready(Ok(()));
            }
            // A key update may require a response. Keep accepting data
            // under write backpressure so full-duplex COPY cannot deadlock.
            if let Poll::Ready(result) = self.drain(cx) {
                result?;
            }
            ready!(self.receive(cx))?;
        }
    }
}

impl AsyncWrite for Stream {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        data: &[u8],
    ) -> Poll<io::Result<usize>> {
        ready!(self.drain(cx))?;
        Poll::Ready(self.tls.writer().write(data))
    }
    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        ready!(self.drain(cx))?;
        Pin::new(&mut self.socket).poll_flush(cx)
    }
    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        self.tls.send_close_notify();
        ready!(self.drain(cx))?;
        Pin::new(&mut self.socket).poll_shutdown(cx)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::env;

    fn refused(dsn: &str, reason: &str) -> Result<()> {
        let err = super::super::connect(&dsn.parse()?, "test")
            .err()
            .context("unexpectedly connected")?;
        ensure!(
            format!("{err:#}").contains(reason),
            "expected {reason}, got {err:#}"
        );
        Ok(())
    }

    #[test]
    fn rejects_plaintext_and_ambiguous_routes() -> Result<()> {
        refused("user=demo", "explicit PostgreSQL host")?;
        refused("host=localhost sslmode=disable", "requires verified TLS")?;
        refused("host=127.0.0.1 sslmode=disable", "requires verified TLS")?;
        #[cfg(unix)]
        {
            refused("host=/socket hostaddr=127.0.0.1", "cannot override")?;
            refused("host=/socket,localhost", "expected TCP hostnames")?;
        }
        Ok(())
    }

    #[test]
    #[ignore = "tools/bench/pg-transport.sh"]
    fn socket_and_plain_server() -> Result<()> {
        let mut sql = super::super::connect(&env::var("CARVE_TEST_POSTGRES")?.parse()?, "test")?;
        let row=sql.query_one("SELECT inet_client_addr() IS NULL, current_setting('search_path'),
            current_setting('statement_timeout'), current_setting('lock_timeout'), current_setting('server_version_num')::integer / 10000",&[])?;
        assert!(row.try_get::<_, bool>(0)?);
        assert_eq!(row.try_get::<_, &str>(1)?, "carve, pg_catalog");
        assert_eq!(row.try_get::<_, &str>(2)?, "10s");
        assert_eq!(row.try_get::<_, &str>(3)?, "5s");
        assert_eq!(row.try_get::<_, i32>(4)?, 18);
        let dsn = env::var("CARVE_TEST_TCP")?;
        refused(&dsn, "server does not support TLS")?;
        refused(
            &format!("{dsn} sslmode=require"),
            "server does not support TLS",
        )?;
        refused(&format!("{dsn} sslmode=disable"), "requires verified TLS")?;
        eprintln!(
            "Unix socket, timeouts and search_path verified. Plain TCP refused with default, require and disable."
        );
        Ok(())
    }

    #[test]
    #[ignore = "tools/bench/pg-transport.sh"]
    fn untrusted_issuer() -> Result<()> {
        refused(&env::var("CARVE_TEST_TCP")?, "UnknownIssuer")
    }

    #[test]
    #[ignore = "tools/bench/pg-transport.sh"]
    fn verified_tcp() -> Result<()> {
        let dsn = env::var("CARVE_TEST_TCP")?;
        refused(
            &dsn.replace("host=127.0.0.1", "host=localhost hostaddr=127.0.0.1"),
            "not valid for name \"localhost\"",
        )?;
        for negotiation in ["postgres", "direct"] {
            let config = format!("{dsn} sslmode=prefer sslnegotiation={negotiation}").parse()?;
            let mut sql = super::super::connect(&config, "test")?;
            let row = sql.query_one(
                "SELECT ssl,version,cipher FROM pg_stat_ssl WHERE pid=pg_backend_pid()",
                &[],
            )?;
            assert!(row.try_get::<_, bool>(0)?);
            let block = vec![0xa5u8; 2 * 1024 * 1024];
            let echo = sql.query_one("SELECT $1::bytea", &[&block])?;
            assert_eq!(echo.try_get::<_, &[u8]>(0)?, block);
            eprintln!(
                "verified TCP {negotiation} {} {} 2 MiB roundtrip. Hostname mismatch rejected.",
                row.try_get::<_, &str>(1)?,
                row.try_get::<_, &str>(2)?
            );
        }
        let root = std::path::PathBuf::from(env::var("PGHOST")?).canonicalize()?;
        let scratch = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../scratch")
            .canonicalize()?;
        ensure!(
            root.parent() == Some(&scratch)
                && root.join("data/postmaster.pid").is_file()
                && dsn.starts_with("host=127.0.0.1 dbname=postgres ")
                && dsn.contains(&format!(" port={} ", env::var("PGPORT")?)),
            "private transport cluster required"
        );
        let store = crate::FileBlobStore::new(root.join("blobs"))?;
        let service = crate::StorageService::postgres(&dsn, store, &[])?;
        let mut world = service.world_gameplay("transport", 123, [7; 32])?;
        assert_eq!(world.map("transport", 123)?, crate::MapId(1));
        let mut archive = crate::archive::Archive::postgres(&dsn, &root.join("blobs"))?;
        archive.backup(&root.join("backup"))?;
        assert!(root.join("backup/carve.dump").is_file());
        eprintln!("Storage, LISTEN and pg_dump with private CA succeeded over TCP.");
        Ok(())
    }
}
