-- Adds or renames one localized name. The FTS triggers keep the search index
-- in sync with the update.
-- Parameters: ?1 ingredient id, ?2 locale, ?3 name
INSERT INTO ingredient_locales (ingredient_id, locale, name)
VALUES (?1, ?2, ?3)
ON CONFLICT(ingredient_id, locale) DO UPDATE SET name = excluded.name
