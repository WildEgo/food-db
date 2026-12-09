-- The full nutrient catalogue for several ingredients: every nutrient is
-- listed for each id, with an amount of 0 when the ingredient has none stored.
-- Parameters: the ingredient ids (/*IDS*/)
SELECT
    ids.ingredient_id AS ingredient_id,
    n.id AS id,
    n.name AS name,
    n.category AS category,
    COALESCE(i_n.amount, 0.0) AS amount,
    COALESCE(i_n.unit, n.default_unit) AS unit
FROM (
    SELECT id AS ingredient_id FROM ingredients WHERE id IN (/*IDS*/)
) ids
CROSS JOIN nutrients n
LEFT JOIN ingredient_nutrients i_n
    ON i_n.nutrient_id = n.id
   AND i_n.ingredient_id = ids.ingredient_id
ORDER BY ids.ingredient_id, n.category, n.name
