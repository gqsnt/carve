-- Horizontal speeds are measured in hundredths of a unit per second.
-- Pre-migration runs retain a NULL speed instead of inventing a comparison.
ALTER TABLE records ADD COLUMN finish_speed INTEGER;
ALTER TABLE splits ADD COLUMN speed INTEGER;
PRAGMA user_version = 2;
