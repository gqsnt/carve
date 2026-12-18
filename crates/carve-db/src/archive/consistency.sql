-- Foreign keys alone do not prove that the correct content was pinned.
WITH pins AS (
 SELECT revision_sha256,map_sha256,supplement_sha256 FROM runs WHERE revision_sha256 IS NOT NULL
 UNION ALL SELECT revision_sha256,map_sha256,supplement_sha256 FROM incident_pins
 UNION ALL SELECT revision_sha256,map_sha256,supplement_sha256 FROM sim_revisions
)
SELECT 'revision content or pin mismatch' WHERE EXISTS (
 SELECT 1 FROM pins p LEFT JOIN sim_revision_objects o ON o.packed_sha256=p.revision_sha256
 WHERE o.packed_sha256 IS NULL OR p.map_sha256<>o.map_sha256 OR p.supplement_sha256<>o.supplement_sha256)
UNION ALL SELECT 'legacy import has media' WHERE EXISTS (
 SELECT 1 FROM runs WHERE provenance='legacy_imported' AND
  (cin_sha256 IS NOT NULL OR cgh_sha256 IS NOT NULL OR revision_sha256 IS NOT NULL OR cin_inline IS NOT NULL))
UNION ALL SELECT 'missing original map package' WHERE EXISTS (
 SELECT 1 FROM maps m LEFT JOIN map_packages p
 ON p.map_id=m.id AND p.name=lower(m.name) AND p.directory_revision=m.revision WHERE p.map_id IS NULL)
UNION ALL SELECT 'inconsistent map package' WHERE EXISTS (
 SELECT 1 FROM map_packages p JOIN maps m ON p.map_id=m.id
 WHERE p.name<>lower(m.name) OR (m.map_sha256 IS NOT NULL AND m.map_sha256 IS DISTINCT FROM p.map_sha256));
