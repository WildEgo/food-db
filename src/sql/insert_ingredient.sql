-- Inserts an externally sourced ingredient. The id is left to SQLite so
-- imported rows never collide with ids synced from the primary database.
-- Parameters: $1 source, $2 source id, $3 barcode, $4 brand,
--             $5 kcal, $6 protein, $7 carbs, $8 fat, $9 fiber,
--             $10 serving size in grams, $11 serving unit,
--             $12 last_sync_at, $13 created_at, $14 updated_at
INSERT INTO ingredients (
    source, source_id, barcode, brand,
    kcal, protein, carbs, fat, fiber, serving_size, serving_unit,
    last_sync_at, created_at, updated_at
)
VALUES (
    $1, $2, $3, $4,
    $5, $6, $7, $8, $9, $10, $11,
    $12, $13, $14
)
RETURNING id
