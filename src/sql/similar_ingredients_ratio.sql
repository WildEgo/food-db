-- Ingredients ranked by "ratio" similarity: the share of calories supplied by
-- protein, carbs and fat. Ignores portion size / energy density, so equal macro
-- splits score 0.0 even when the kcal differ; kcal only breaks ties.
-- Parameters: ?1 reference ingredient id, ?2 locale, ?3 reference id to skip,
--             ?4 limit, ?5 offset, ?6 USDA-only flag (1/0)
WITH reference AS (
    SELECT
        kcal,
        protein,
        carbs,
        fat,
        protein * 4.0 / kcal AS protein_ratio,
        carbs * 4.0 / kcal AS carbs_ratio,
        fat * 9.0 / kcal AS fat_ratio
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
        ABS(i.protein * 4.0 / i.kcal - r.protein_ratio)
        + ABS(i.carbs * 4.0 / i.kcal - r.carbs_ratio)
        + ABS(i.fat * 9.0 / i.kcal - r.fat_ratio)
    ) / 3.0 AS similarity_distance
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
