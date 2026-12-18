-- An imported ingredient addressed by its external identity, named in the
-- caller's preferred locale with fallback to any available locale.
-- Parameters: $1 locale, $2 source, $3 source id
SELECT
    i.id AS id,
    i.source_id AS source_id,
    i.barcode AS barcode,
    i.brand AS brand,
    COALESCE(CAST(i.kcal AS DOUBLE PRECISION), 0.0) AS kcal,
    COALESCE(CAST(i.protein AS DOUBLE PRECISION), 0.0) AS protein,
    COALESCE(CAST(i.carbs AS DOUBLE PRECISION), 0.0) AS carbs,
    COALESCE(CAST(i.fat AS DOUBLE PRECISION), 0.0) AS fat,
    COALESCE(CAST(i.fiber AS DOUBLE PRECISION), 0.0) AS fiber,
    i.serving_size AS serving_size,
    i.serving_unit AS serving_unit,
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
    ) AS name
FROM ingredients i
WHERE i.source = $2
  AND i.source_id = $3
LIMIT 1
