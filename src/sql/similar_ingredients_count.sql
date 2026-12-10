-- Number of ingredients that can be compared with the reference ingredient.
-- Parameters: ?1 reference ingredient id, ?2 USDA-only flag (1/0)
SELECT COUNT(*) AS total
FROM ingredients i
WHERE i.id != ?1
  AND (?2 = 0 OR i.source = 'usda')
  AND i.kcal > 0
  AND i.protein IS NOT NULL
  AND i.carbs IS NOT NULL
  AND i.fat IS NOT NULL
