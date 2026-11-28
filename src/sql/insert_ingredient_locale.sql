-- Adds one localized name for an imported ingredient.
-- Parameters: ?1 ingredient id, ?2 locale, ?3 name
INSERT INTO ingredient_locales (ingredient_id, locale, name)
VALUES (?1, ?2, ?3)
