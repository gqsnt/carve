#!/usr/bin/env bash
# Private PostgreSQL 18 transport tests. No production DSN or CA required.
set -euo pipefail
umask 077
cd "$(dirname "$0")/../.."
export PATH="${PG_BIN:-/usr/lib/postgresql/18/bin}:$PATH"
mkdir -p scratch/tmp
export TMPDIR="$PWD/scratch/tmp"
cluster=$(mktemp -d "$PWD/scratch/pg-test-XXXXXXXX")
stop_transport_test() {
    if [[ -f "$cluster/data/postmaster.pid" ]]; then
        pg_ctl -D "$cluster/data" -m fast -w stop
    fi
    if [[ "$cluster" == "$PWD"/scratch/pg-test-???????? && ! -e "$cluster/data/postmaster.pid" ]]; then
        rm -rf -- "$cluster"
        echo 'Removed private transport cluster and ephemeral keys'
    fi
}
trap stop_transport_test EXIT
export PGHOST="$cluster" PGDATABASE=postgres PGUSER="$(id -un)"
PGPORT=$(python3 -c 'import socket
with socket.socket() as sock:
    sock.bind(("127.0.0.1", 0))
    print(sock.getsockname()[1])')
export PGPORT
openssl rand -hex 32 >"$cluster/password"
export CARVE_TEST_POSTGRES="host=$PGHOST dbname=$PGDATABASE user=$PGUSER port=$PGPORT"
export CARVE_TEST_TCP="host=127.0.0.1 dbname=$PGDATABASE user=$PGUSER port=$PGPORT password=$(cat "$cluster/password")"
unset CARVE_PG_SSLROOTCERT
initdb -D "$cluster/data" --no-locale -E UTF8 --auth-local=trust --auth-host=scram-sha-256 \
    --pwfile="$cluster/password" >"$cluster/init.log"
cat >>"$cluster/data/postgresql.conf" <<PG
listen_addresses = '127.0.0.1'
port = $PGPORT
unix_socket_directories = '$cluster'
ssl = off
PG
pg_ctl -D "$cluster/data" -l "$cluster/server.log" -w start
psql -XAtc "select version()"
suite=(cargo test "$@" -p carve-db --features postgres --lib)
"${suite[@]}" pg::tls::tests::socket_and_plain_server -- --exact --ignored --nocapture
openssl req -new -x509 -nodes -newkey rsa:2048 -days 1 -subj '/CN=Carve disposable test CA' \
    -addext 'basicConstraints=critical,CA:TRUE' -keyout "$cluster/ca.key" -out "$cluster/ca.crt" 2>"$cluster/ca.log"
openssl req -new -nodes -newkey rsa:2048 -subj '/CN=disposable.invalid' \
    -keyout "$cluster/data/server.key" -out "$cluster/server.csr" 2>"$cluster/server-key.log"
openssl x509 -req -in "$cluster/server.csr" -CA "$cluster/ca.crt" -CAkey "$cluster/ca.key" \
    -days 1 -extfile <(printf '%s\n' 'subjectAltName=IP:127.0.0.1' 'extendedKeyUsage=serverAuth') \
    -out "$cluster/data/server.crt"
echo 'ssl = on' >>"$cluster/data/postgresql.conf"
pg_ctl -D "$cluster/data" -l "$cluster/server.log" -m fast -w restart
"${suite[@]}" pg::tls::tests::untrusted_issuer -- --exact --ignored --nocapture
export CARVE_PG_SSLROOTCERT="$cluster/ca.crt"
"${suite[@]}" pg::tls::tests::verified_tcp -- --exact --ignored --nocapture
