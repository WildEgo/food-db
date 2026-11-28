-- Total rows matching ingredients_barcode.sql.
-- Parameters: ?1 barcode, ?2 brand LIKE pattern or NULL
SELECT COUNT(*) AS total
FROM ingredients i
WHERE i.barcode = ?1
  AND (?2 IS NULL OR LOWER(COALESCE(i.brand, '')) LIKE LOWER(?2))
  -- Numeric filters: kcal, protein, carbs, fat, fiber; each lte, eq, gte.
  AND (?3 IS NULL OR COALESCE(i.kcal, 0.0) <= ?3)
  AND (?4 IS NULL OR COALESCE(i.kcal, 0.0) = ?4)
  AND (?5 IS NULL OR COALESCE(i.kcal, 0.0) >= ?5)
  AND (?6 IS NULL OR COALESCE(i.protein, 0.0) <= ?6)
  AND (?7 IS NULL OR COALESCE(i.protein, 0.0) = ?7)
  AND (?8 IS NULL OR COALESCE(i.protein, 0.0) >= ?8)
  AND (?9 IS NULL OR COALESCE(i.carbs, 0.0) <= ?9)
  AND (?10 IS NULL OR COALESCE(i.carbs, 0.0) = ?10)
  AND (?11 IS NULL OR COALESCE(i.carbs, 0.0) >= ?11)
  AND (?12 IS NULL OR COALESCE(i.fat, 0.0) <= ?12)
  AND (?13 IS NULL OR COALESCE(i.fat, 0.0) = ?13)
  AND (?14 IS NULL OR COALESCE(i.fat, 0.0) >= ?14)
  AND (?15 IS NULL OR COALESCE(i.fiber, 0.0) <= ?15)
  AND (?16 IS NULL OR COALESCE(i.fiber, 0.0) = ?16)
  AND (?17 IS NULL OR COALESCE(i.fiber, 0.0) >= ?17)
