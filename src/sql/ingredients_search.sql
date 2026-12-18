-- Full-text ingredient search: FTS5 over localized names and brands, so a
-- match never scans the ingredients table. Hits from either index count as a
-- hit, are deduplicated per ingredient and ranked best-first (bm25 scores are
-- negative in SQLite, so ascending order is best first). Brand hits sort after
-- name hits because their score is 0.0.
--
-- The `page` CTE ranks and counts in one pass, keeping only ids, so the
-- localized name of the page's rows is resolved for those rows alone.
-- Parameters: $1 FTS5 match expression, $2 locale, $3 brand LIKE pattern or
--             NULL, $4 limit, $5 offset, then the numeric filters
WITH scored AS (
    SELECT
        il.ingredient_id AS ingredient_id,
        -ts_rank(
            to_tsvector('simple', immutable_unaccent(il.name)),
            to_tsquery('simple', immutable_unaccent($1))
        )::double precision AS score
    FROM ingredient_locales il
    WHERE to_tsvector('simple', immutable_unaccent(il.name))
          @@ to_tsquery('simple', immutable_unaccent($1))
    UNION ALL
    SELECT
        i.id AS ingredient_id,
        0.0::double precision AS score
    FROM ingredients i
    WHERE to_tsvector('simple', immutable_unaccent(COALESCE(i.brand, '')))
          @@ to_tsquery('simple', immutable_unaccent($1))
),
best AS (
    SELECT
        ingredient_id,
        score,
        ROW_NUMBER() OVER (
            PARTITION BY ingredient_id
            ORDER BY score
        ) AS rn
    FROM scored
),
page AS (
    SELECT
        i.id AS id,
        m.score AS score,
        ROW_NUMBER() OVER (ORDER BY m.score, i.id) AS pos,
        -- Number of distinct ingredients matching, computed without a second
        -- pass over the ranking.
        COUNT(*) OVER () AS total
    FROM ingredients i
    JOIN best m ON m.ingredient_id = i.id AND m.rn = 1
    WHERE ($3 IS NULL OR LOWER(COALESCE(i.brand, '')) LIKE LOWER($3))
  -- Numeric filters: kcal, protein, carbs, fat, fiber; each lte, eq, gte.
  AND ($6 IS NULL OR COALESCE(i.kcal, 0.0) <= $6)
  AND ($7 IS NULL OR COALESCE(i.kcal, 0.0) = $7)
  AND ($8 IS NULL OR COALESCE(i.kcal, 0.0) >= $8)
  AND ($9 IS NULL OR COALESCE(i.protein, 0.0) <= $9)
  AND ($10 IS NULL OR COALESCE(i.protein, 0.0) = $10)
  AND ($11 IS NULL OR COALESCE(i.protein, 0.0) >= $11)
  AND ($12 IS NULL OR COALESCE(i.carbs, 0.0) <= $12)
  AND ($13 IS NULL OR COALESCE(i.carbs, 0.0) = $13)
  AND ($14 IS NULL OR COALESCE(i.carbs, 0.0) >= $14)
  AND ($15 IS NULL OR COALESCE(i.fat, 0.0) <= $15)
  AND ($16 IS NULL OR COALESCE(i.fat, 0.0) = $16)
  AND ($17 IS NULL OR COALESCE(i.fat, 0.0) >= $17)
  AND ($18 IS NULL OR COALESCE(i.fiber, 0.0) <= $18)
  AND ($19 IS NULL OR COALESCE(i.fiber, 0.0) = $19)
  AND ($20 IS NULL OR COALESCE(i.fiber, 0.0) >= $20)
    ORDER BY /*ORDER_BY*/
    LIMIT $4 OFFSET $5
)
SELECT
    i.id,
    COALESCE(
        (
            SELECT il.name
            FROM ingredient_locales il
            WHERE il.ingredient_id = i.id
            ORDER BY
                CASE WHEN il.locale = $2 THEN 0 ELSE 1 END,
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
    NULL::double precision AS similarity_distance,
    p.total
FROM page p
JOIN ingredients i ON i.id = p.id
ORDER BY p.pos
