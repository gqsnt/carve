-- A pre-versioned run has no reliable gameplay identity. Retain every
-- historical ID, even when two existing boards already share a digest.
WITH candidates AS (
    SELECT DISTINCT map,map_sha256 FROM runs WHERE sim_version<>'legacy'
), known AS (
    SELECT map FROM candidates GROUP BY map HAVING count(*)=1
)
INSERT INTO map_packages(name,directory_revision,map_id,map_sha256,first_seen)
 SELECT lower(m.name),m.revision,m.id,c.map_sha256,$1 FROM maps m
 LEFT JOIN (candidates c JOIN known k ON c.map=k.map) ON m.id=c.map;
