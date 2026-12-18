-- Browse ingredients (no text search), optionally narrowed to a brand.
-- Parameters: $1 locale, $2 brand LIKE pattern or NULL, $3 limit, $4 offset
SELECT
    i.id,
    COALESCE(
        (
            SELECT il.name
            FROM ingredient_locales il
            WHERE il.ingredient_id = i.id
            ORDER BY
                CASE WHEN il.locale = $1 THEN 0 ELSE 1 END,
                il.id ASC
            LIMIT 1
        ),
        'Unknown'
    ) AS name,
    i.brand,
    i.barcode,
    COALESCE(CAST(i.kcal AS DOUBLE PRECISION), 0.0) AS kcal,
    COALESCE(CAST(i.protein AS DOUBLE PRECISION), 0.0) AS protein,
    COALESCE(CAST(i.carbs AS DOUBLE PRECISION), 0.0) AS carbs,
    COALESCE(CAST(i.fat AS DOUBLE PRECISION), 0.0) AS fat,
    COALESCE(CAST(i.fiber AS DOUBLE PRECISION), 0.0) AS fiber,
    i.serving_size AS serving_size,
    i.serving_unit AS serving_unit,
    NULL::double precision AS similarity_distance
FROM ingredients i
WHERE ($2 IS NULL OR LOWER(COALESCE(i.brand, '')) LIKE LOWER($2))
  -- Numeric filters: kcal, protein, carbs, fat, fiber; each lte, eq, gte.
  AND ($5 IS NULL OR COALESCE(i.kcal, 0.0) <= $5)
  AND ($6 IS NULL OR COALESCE(i.kcal, 0.0) = $6)
  AND ($7 IS NULL OR COALESCE(i.kcal, 0.0) >= $7)
  AND ($8 IS NULL OR COALESCE(i.protein, 0.0) <= $8)
  AND ($9 IS NULL OR COALESCE(i.protein, 0.0) = $9)
  AND ($10 IS NULL OR COALESCE(i.protein, 0.0) >= $10)
  AND ($11 IS NULL OR COALESCE(i.carbs, 0.0) <= $11)
  AND ($12 IS NULL OR COALESCE(i.carbs, 0.0) = $12)
  AND ($13 IS NULL OR COALESCE(i.carbs, 0.0) >= $13)
  AND ($14 IS NULL OR COALESCE(i.fat, 0.0) <= $14)
  AND ($15 IS NULL OR COALESCE(i.fat, 0.0) = $15)
  AND ($16 IS NULL OR COALESCE(i.fat, 0.0) >= $16)
  AND ($17 IS NULL OR COALESCE(i.fiber, 0.0) <= $17)
  AND ($18 IS NULL OR COALESCE(i.fiber, 0.0) = $18)
  AND ($19 IS NULL OR COALESCE(i.fiber, 0.0) >= $19)
ORDER BY /*ORDER_BY*/
LIMIT $3 OFFSET $4
