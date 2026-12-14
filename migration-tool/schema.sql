PRAGMA foreign_keys = ON;

CREATE TABLE IF NOT EXISTS ingredients (
    id INTEGER PRIMARY KEY,
    source TEXT,
    source_id TEXT,
    barcode TEXT,
    brand TEXT,

    kcal REAL NOT NULL DEFAULT 0,
    protein REAL NOT NULL DEFAULT 0,
    carbs REAL NOT NULL DEFAULT 0,
    fat REAL NOT NULL DEFAULT 0,
    fiber REAL NOT NULL DEFAULT 0,

    -- Grams in one serving, when the provider reports a weight per serving.
    serving_size REAL,
    -- Name of one serving ("pill", "scoop", ...), when a serving is counted
    -- rather than weighed. One serving is one unit and weighs serving_size g.
    serving_unit TEXT,

    last_sync_at TEXT,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,

    UNIQUE(source, source_id)
);

CREATE TABLE IF NOT EXISTS ingredient_locales (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    ingredient_id INTEGER NOT NULL,
    locale TEXT NOT NULL,
    name TEXT NOT NULL,

    FOREIGN KEY (ingredient_id)
        REFERENCES ingredients(id) ON DELETE CASCADE,

    UNIQUE(ingredient_id, locale)
);

CREATE TABLE IF NOT EXISTS nutrients (
    id TEXT PRIMARY KEY,
    name TEXT NOT NULL,
    category TEXT NOT NULL,
    default_unit TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS ingredient_nutrients (
    source_record_id TEXT PRIMARY KEY,
    sort_order INTEGER NOT NULL DEFAULT 0,
    ingredient_id INTEGER NOT NULL,
    nutrient_id TEXT NOT NULL,
    amount REAL NOT NULL,
    unit TEXT NOT NULL,

    FOREIGN KEY (ingredient_id) REFERENCES ingredients(id) ON DELETE CASCADE,
    FOREIGN KEY (nutrient_id) REFERENCES nutrients(id)
);

CREATE INDEX IF NOT EXISTS idx_ingredient_locales_name
    ON ingredient_locales(name COLLATE NOCASE);

CREATE INDEX IF NOT EXISTS idx_ingredient_locales_locale
    ON ingredient_locales(locale, name COLLATE NOCASE);

CREATE INDEX IF NOT EXISTS idx_ingredients_barcode
    ON ingredients(barcode);

-- Covering index for the similarity endpoints: the ranked CTE reads the macro
-- columns plus id and source, so the scan never reads table rows. Partial on
-- the rows the queries accept (kcal > 0).
CREATE INDEX IF NOT EXISTS idx_ingredients_similarity
    ON ingredients(kcal, protein, carbs, fat, source, id)
    WHERE kcal > 0;

CREATE INDEX IF NOT EXISTS idx_ingredient_nutrients_nutrient
    ON ingredient_nutrients(nutrient_id, amount);

CREATE INDEX IF NOT EXISTS idx_ingredient_nutrients_lookup
    ON ingredient_nutrients(ingredient_id, nutrient_id);

-- Full-text search over localized ingredient names.
-- `unicode61 remove_diacritics 2` folds case and accents, so "acucar" matches
-- "Açúcar" and "yogurte" matches "Yogurte".
CREATE VIRTUAL TABLE IF NOT EXISTS ingredient_locales_fts USING fts5(
    name,
    content = 'ingredient_locales',
    content_rowid = 'id',
    tokenize = 'unicode61 remove_diacritics 2'
);

-- Keep the index in sync with the content table.
CREATE TRIGGER IF NOT EXISTS ingredient_locales_fts_ai
AFTER INSERT ON ingredient_locales BEGIN
    INSERT INTO ingredient_locales_fts (rowid, name) VALUES (new.id, new.name);
END;

CREATE TRIGGER IF NOT EXISTS ingredient_locales_fts_ad
AFTER DELETE ON ingredient_locales BEGIN
    INSERT INTO ingredient_locales_fts (ingredient_locales_fts, rowid, name)
    VALUES ('delete', old.id, old.name);
END;

CREATE TRIGGER IF NOT EXISTS ingredient_locales_fts_au
AFTER UPDATE ON ingredient_locales BEGIN
    INSERT INTO ingredient_locales_fts (ingredient_locales_fts, rowid, name)
    VALUES ('delete', old.id, old.name);
    INSERT INTO ingredient_locales_fts (rowid, name) VALUES (new.id, new.name);
END;

-- Full-text search over brands, so matching a brand never scans the table.
-- Brands are nullable; the index stores an empty string for them.
CREATE VIRTUAL TABLE IF NOT EXISTS ingredients_brand_fts USING fts5(
    brand,
    content = 'ingredients',
    content_rowid = 'id',
    tokenize = 'unicode61 remove_diacritics 2'
);

CREATE TRIGGER IF NOT EXISTS ingredients_brand_fts_ai
AFTER INSERT ON ingredients BEGIN
    INSERT INTO ingredients_brand_fts (rowid, brand)
    VALUES (new.id, COALESCE(new.brand, ''));
END;

CREATE TRIGGER IF NOT EXISTS ingredients_brand_fts_ad
AFTER DELETE ON ingredients BEGIN
    INSERT INTO ingredients_brand_fts (ingredients_brand_fts, rowid, brand)
    VALUES ('delete', old.id, COALESCE(old.brand, ''));
END;

CREATE TRIGGER IF NOT EXISTS ingredients_brand_fts_au
AFTER UPDATE OF brand ON ingredients BEGIN
    INSERT INTO ingredients_brand_fts (ingredients_brand_fts, rowid, brand)
    VALUES ('delete', old.id, COALESCE(old.brand, ''));
    INSERT INTO ingredients_brand_fts (rowid, brand)
    VALUES (new.id, COALESCE(new.brand, ''));
END;

-- Backfill the brand index for rows that predate it.
INSERT INTO ingredients_brand_fts (ingredients_brand_fts) VALUES ('rebuild');