-- Ingredients ranked by "total" similarity: absolute kcal, protein, carbs and
-- fat per 100g, weighted towards protein and fat. Each delta is normalized
-- against a floor so small values cannot blow up the distance.
-- Parameters: ?1 reference ingredient id, ?2 locale, ?3 reference id to skip,
--             ?4 limit, ?5 offset, ?6 USDA-only flag (1/0)
WITH reference AS (
    SELECT
        kcal,
        protein,
        carbs,
        fat
    FROM ingredients
    WHERE id = ?1 AND kcal > 0
)
SELECT
    i.id,
    COALESCE(
        (
            SELECT il.name
            FROM ingredient_locales il
            WHERE il.ingredient_id = i.id
            ORDER BY
                CASE WHEN il.locale = ?2 THEN 0 ELSE 1 END,
                il.id ASC
            LIMIT 1
        ),
        'Unknown'
    ) AS name,
    i.brand,
    i.barcode,
    COALESCE(CAST(i.kcal AS REAL), 0.0) AS kcal,
    COALESCE(CAST(i.protein AS REAL), 0.0) AS protein,
    COALESCE(CAST(i.carbs AS REAL), 0.0) AS carbs,
    COALESCE(CAST(i.fat AS REAL), 0.0) AS fat,
    COALESCE(CAST(i.fiber AS REAL), 0.0) AS fiber,
    i.serving_size AS serving_size,
    i.serving_unit AS serving_unit,
    (
        2.0 * ABS(i.kcal - r.kcal) / MAX(r.kcal, 10.0)
        + 3.0 * ABS(i.protein - r.protein) / MAX(r.protein, 5.0)
        + 2.0 * ABS(i.carbs - r.carbs) / MAX(r.carbs, 5.0)
        + 3.0 * ABS(i.fat - r.fat) / MAX(r.fat, 5.0)
    ) / 10.0 AS similarity_distance
FROM ingredients i
CROSS JOIN reference r
WHERE i.id != ?3
  AND (?6 = 0 OR i.source = 'usda')
  AND i.kcal > 0
  AND i.protein IS NOT NULL
  AND i.carbs IS NOT NULL
  AND i.fat IS NOT NULL
ORDER BY similarity_distance ASC, ABS(i.kcal - r.kcal) ASC, i.id ASC
LIMIT ?4 OFFSET ?5
