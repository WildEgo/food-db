-- Nutrient breakdown for one ingredient, ordered for display.
-- Parameters: ?1 ingredient id
SELECT
    n.id AS id,
    n.name AS name,
    n.category AS category,
    i_n.amount AS amount,
    i_n.unit AS unit
FROM ingredient_nutrients i_n
JOIN nutrients n ON n.id = i_n.nutrient_id
WHERE i_n.ingredient_id = ?1
ORDER BY n.category, n.name
