-- One bounded anti-join per declared PostgreSQL FK, matching the
-- default MATCH SIMPLE treatment of nullable composite keys.
SELECT f.conname, f.convalidated AND f.conenforced,
 pg_catalog.format('SELECT EXISTS (SELECT FROM %s c WHERE %s AND NOT EXISTS (SELECT FROM %s p WHERE %s))',
   f.conrelid::regclass, string_agg(pg_catalog.format('c.%I IS NOT NULL', a.attname),' AND '),
   f.confrelid::regclass, string_agg(pg_catalog.format('p.%I=c.%I', b.attname,a.attname),' AND '))
FROM pg_catalog.pg_constraint f
 CROSS JOIN LATERAL unnest(f.conkey,f.confkey) AS k(child,parent)
 JOIN pg_catalog.pg_attribute a ON a.attrelid=f.conrelid AND a.attnum=k.child
 JOIN pg_catalog.pg_attribute b ON b.attrelid=f.confrelid AND b.attnum=k.parent
WHERE f.contype='f' AND f.connamespace='carve'::regnamespace
GROUP BY f.oid,f.conname,f.convalidated,f.conenforced,f.conrelid,f.confrelid
ORDER BY f.conname;
