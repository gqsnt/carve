-- Only one historical board can be the destination of a new repack.
-- Prefer the catalog's active board, then the oldest ID. Exact package
-- lookups still resolve every other historical ID without a merge.
WITH ranked AS (
 SELECT p.map_id,p.map_sha256,
 row_number() OVER (PARTITION BY p.name,p.map_sha256
    ORDER BY CASE WHEN c.current_id=p.map_id THEN 0 ELSE 1 END,p.map_id) AS priority
 FROM map_packages p LEFT JOIN catalog c ON lower(c.name)=p.name
 WHERE p.map_sha256 IS NOT NULL
)
UPDATE maps SET map_sha256=r.map_sha256 FROM ranked r
 WHERE maps.id=r.map_id AND r.priority=1;
