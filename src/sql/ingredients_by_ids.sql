-- Several ingredients, named in the caller's preferred locale with fallback
-- to any available locale.
-- Parameters: $1 locale, then the ingredient ids (/*IDS*/)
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
WHERE i.id IN (/*IDS*/)
ORDER BY i.id ASC
