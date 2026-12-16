ALTER TABLE reports ADD COLUMN chat_context TEXT NOT NULL DEFAULT '';
PRAGMA user_version=7;
