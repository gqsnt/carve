-- Scope keys collapse repeated writes. The singleton establishes commit
-- order even when transactions touch different boards. Exactly one
-- counter increment and NOTIFY per transaction, including policy triggers.
ALTER TABLE meta ADD COLUMN publisher xid8;
CREATE TABLE publication(scope integer NOT NULL, subject bigint NOT NULL, epoch bigint NOT NULL, PRIMARY KEY(scope,subject));
CREATE INDEX publication_cursor ON publication(epoch);
CREATE INDEX personal_times ON runs(player,map,track,stage,style,elapsed_ns,id)
  WHERE status IN ('active','restored','legacy');
CREATE INDEX map_delta ON runs(map,id);
CREATE FUNCTION publish_change(kind integer, target bigint) RETURNS void
 LANGUAGE plpgsql SET search_path=carve,pg_catalog AS $$
DECLARE n bigint;
BEGIN
 UPDATE meta SET epoch=epoch+1, publisher=pg_current_xact_id()
   WHERE publisher IS DISTINCT FROM pg_current_xact_id() RETURNING epoch INTO n;
 IF FOUND THEN
   PERFORM pg_notify('carve_changed',n::text);
 ELSE
   SELECT epoch INTO STRICT n FROM meta;
 END IF;
 INSERT INTO publication VALUES(kind,target,n)
   ON CONFLICT(scope,subject) DO UPDATE SET epoch=excluded.epoch;
END $$;
CREATE OR REPLACE FUNCTION changed() RETURNS void
 LANGUAGE sql SET search_path=carve,pg_catalog AS $$ SELECT publish_change(0,0) $$;
