-- The nutrient catalogue, used to name, categorize and unit-convert nutrient
-- amounts reported by external providers.
-- Parameters: none
SELECT
    n.id AS id,
    n.name AS name,
    n.category AS category,
    n.default_unit AS default_unit
FROM nutrients n
ORDER BY n.id
