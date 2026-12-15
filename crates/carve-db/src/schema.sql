CREATE TABLE players (
    id INTEGER PRIMARY KEY,
    name TEXT UNIQUE NOT NULL COLLATE NOCASE CHECK(length(name) BETWEEN 1 AND 48)
) STRICT;

CREATE TABLE catalog (
    name TEXT PRIMARY KEY COLLATE NOCASE,
    current_id INTEGER REFERENCES maps(id)
) STRICT, WITHOUT ROWID;

CREATE TABLE maps (
    id INTEGER PRIMARY KEY,
    name TEXT NOT NULL COLLATE NOCASE,
    revision INTEGER NOT NULL,
    UNIQUE(name, revision)
) STRICT;

CREATE TABLE zones (
    map INTEGER REFERENCES maps(id),
    track INTEGER,
    kind INTEGER,
    number INTEGER,
    x0 REAL NOT NULL, y0 REAL NOT NULL, z0 REAL NOT NULL,
    x1 REAL NOT NULL, y1 REAL NOT NULL, z1 REAL NOT NULL,
    spawn_x REAL, spawn_y REAL, spawn_z REAL,
    pitch REAL, yaw REAL,
    speed_limit REAL NOT NULL,
    PRIMARY KEY(map, track, kind, number)
) STRICT, WITHOUT ROWID;

-- Only personal bests need to be retained. The world record is the first
-- row in the board's time index. An immutable ID identifies each ghost.
CREATE TABLE records (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    map INTEGER NOT NULL REFERENCES maps(id),
    rules INTEGER NOT NULL,
    track INTEGER NOT NULL,
    stage INTEGER NOT NULL,
    style INTEGER NOT NULL,
    player INTEGER NOT NULL REFERENCES players(id),
    tick_ns INTEGER NOT NULL,
    ticks INTEGER NOT NULL,
    elapsed_ns INTEGER NOT NULL,
    jumps INTEGER NOT NULL,
    strafes INTEGER NOT NULL,
    sync INTEGER NOT NULL,
    played INTEGER NOT NULL DEFAULT (unixepoch()),
    UNIQUE(map, rules, track, stage, style, player)
) STRICT;
CREATE INDEX leaderboard ON records(map, rules, track, stage, style, elapsed_ns);
CREATE INDEX completed ON records(player, style, map) WHERE stage = 0 AND track = 0;

CREATE TABLE ghosts (
    record INTEGER PRIMARY KEY REFERENCES records(id) ON DELETE CASCADE,
    frames BLOB NOT NULL
) STRICT;
CREATE TABLE splits (
    record INTEGER REFERENCES records(id) ON DELETE CASCADE,
    ordinal INTEGER,
    kind INTEGER NOT NULL,
    number INTEGER NOT NULL,
    tick INTEGER NOT NULL,
    elapsed_ns INTEGER NOT NULL,
    PRIMARY KEY(record, ordinal)
) STRICT, WITHOUT ROWID;

PRAGMA application_id = 0x43525645;
PRAGMA user_version = 1;
