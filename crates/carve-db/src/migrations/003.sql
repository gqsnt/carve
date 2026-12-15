-- Alternate physical volumes can count as a single checkpoint or stage.
-- Existing route numbers and all board keys stay intact.
ALTER TABLE zones RENAME TO zones_v2;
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
    branch INTEGER,
    PRIMARY KEY(map, track, kind, number, branch)
) STRICT, WITHOUT ROWID;
INSERT INTO zones SELECT *, 0 FROM zones_v2;
DROP TABLE zones_v2;
PRAGMA user_version = 3;
