-- Local id for an externally sourced record, used to flag search results that
-- are already in our database.
-- Parameters: ?1 source, ?2 source id
SELECT i.id AS id
FROM ingredients i
WHERE i.source = ?1
  AND i.source_id = ?2
LIMIT 1
