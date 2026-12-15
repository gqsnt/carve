-- An edited course can retain map brushes on untouched gates. Existing
-- user coordinates and imported boxes remain authoritative.
ALTER TABLE zones ADD COLUMN brush INTEGER NOT NULL DEFAULT 0;
PRAGMA user_version = 4;
