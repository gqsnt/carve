ALTER TABLE reports ADD COLUMN chat_context TEXT NOT NULL DEFAULT '';
UPDATE meta SET schema_version=7;
