-- Links a nutrient amount to an imported ingredient.
-- `source_record_id` is unique per row, so it is derived from the external
-- source, the external id and the nutrient id.
-- Parameters: $1 source record id, $2 sort order, $3 ingredient id,
--             $4 nutrient id, $5 amount, $6 unit
INSERT INTO ingredient_nutrients (
    source_record_id, sort_order, ingredient_id, nutrient_id, amount, unit
)
VALUES ($1, $2, $3, $4, $5, $6)
ON CONFLICT (source_record_id) DO UPDATE SET
    sort_order = EXCLUDED.sort_order,
    ingredient_id = EXCLUDED.ingredient_id,
    nutrient_id = EXCLUDED.nutrient_id,
    amount = EXCLUDED.amount,
    unit = EXCLUDED.unit
