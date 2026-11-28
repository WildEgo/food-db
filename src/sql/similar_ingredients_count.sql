-- Number of ingredients that can be compared with the reference ingredient.
-- Parameters: ?1 reference ingredient id
SELECT COUNT(*) AS total
FROM ingredients i
WHERE i.id != ?1
  AND i.kcal > 0
  AND i.protein IS NOT NULL
  AND i.carbs IS NOT NULL
  AND i.fat IS NOT NULL
