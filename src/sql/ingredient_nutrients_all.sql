-- The full nutrient catalogue for one ingredient: every nutrient known to the
-- database is listed, with an amount of 0 when the ingredient has none stored,
-- so the breakdown always has the same shape. A stored record keeps its own
-- unit; anything missing falls back to the nutrient's default unit.
-- Parameters: ?1 ingredient id
SELECT
    n.id AS id,
    n.name AS name,
    n.category AS category,
    COALESCE(i_n.amount, 0.0) AS amount,
    COALESCE(i_n.unit, n.default_unit) AS unit
FROM nutrients n
LEFT JOIN ingredient_nutrients i_n
    ON i_n.nutrient_id = n.id
   AND i_n.ingredient_id = ?1
ORDER BY n.category, n.name
