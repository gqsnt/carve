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
function stop_carve_test_postgres() {
    if [[ -f "$cluster/data/postmaster.pid" ]]; then
        pg_ctl -D "$cluster/data" -m fast -w stop
    fi
}
trap stop_carve_test_postgres EXIT
pg_ctl -D "$cluster/data" -o "-h '' -k '$PGHOST'" -l "$cluster/server.log" -w start
psql -XAtc "select version()"
"$@"
