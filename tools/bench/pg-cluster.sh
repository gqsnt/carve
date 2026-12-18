#!/usr/bin/env bash
# Run one command against a fresh private, socket-only test database.
set -euo pipefail
cd "$(dirname "$0")/../.."
export PATH="${PG_BIN:-/usr/lib/postgresql/18/bin}:$PATH"
mkdir -p scratch/tmp
export TMPDIR="$PWD/scratch/tmp"
cluster=$(mktemp -d "$PWD/scratch/pg-test-XXXXXXXX")
export PGHOST="$cluster" PGDATABASE=postgres PGUSER="$(id -un)" PGPORT=5432
export CARVE_TEST_POSTGRES="host=$PGHOST dbname=$PGDATABASE user=$PGUSER"
initdb -D "$cluster/data" --no-locale -E UTF8 -A trust >"$cluster/init.log"
# Separate opt-in profile for the seeded two-Hub workload. Keep initdb
# defaults for ordinary suites and persist these settings across outage tests.
if [[ ${1:-} == --million-rows ]]; then
    shift
    cat >> "$cluster/data/postgresql.conf" <<'PG'
shared_buffers = 1GB
max_wal_size = 4GB
wal_buffers = 32MB
# Keep whole segments allocated. Extending sparse WAL files during the
# first record burst made synchronous commits stall on the test SSD.
wal_init_zero = on
wal_compression = lz4
track_wal_io_timing = on
track_io_timing = on
log_autovacuum_min_duration = 0
log_checkpoints = on
PG
    # Synchronous writes on Linux keep the durability boundary at commit.
    if [[ $(uname -s) == Linux ]]; then
        echo 'wal_sync_method = open_datasync' >> "$cluster/data/postgresql.conf"
    fi
fi
function stop_carve_test_postgres() {
    if [[ -f "$cluster/data/postmaster.pid" ]]; then
        pg_ctl -D "$cluster/data" -m fast -w stop
    fi
}
trap stop_carve_test_postgres EXIT
pg_ctl -D "$cluster/data" -o "-h '' -k '$PGHOST'" -l "$cluster/server.log" -w start
psql -XAtc "select version()"
"$@"
