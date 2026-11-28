-- Removes one nutrient amount from an ingredient. Used when a PATCH sets the
-- amount to null, and before re-inserting an amount so an imported record id
-- never ends up duplicated for the same nutrient.
-- Parameters: ?1 ingredient id, ?2 nutrient id
DELETE FROM ingredient_nutrients
WHERE ingredient_id = ?1 AND nutrient_id = ?2
