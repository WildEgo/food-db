import os
import sqlite3
from pathlib import Path
from datetime import datetime, timezone

import psycopg
from psycopg.rows import dict_row
from dotenv import load_dotenv
from decimal import Decimal


def to_sqlite_value(value):
    if isinstance(value, Decimal):
        return float(value)

    if hasattr(value, "isoformat"):
        return value.isoformat()

    return value


MACROS = ("kcal", "protein", "carbs", "fat", "fiber")


def ingredient_row(row):
    """Copy a row for SQLite, storing unknown macros as 0 instead of NULL."""
    values = {key: to_sqlite_value(value) for key, value in row.items()}

    for macro in MACROS:
        if values.get(macro) is None:
            values[macro] = 0.0

    return values


def deduplicate_ingredients(ingredients, locales, nutrient_rows):
    """
    Deduplicate externally sourced ingredients.

    Keeps the lowest ingredient ID as canonical.
    Merges translations and nutrient records into it.
    """

    groups = {}

    for ingredient in ingredients:
        source = ingredient["source"]
        source_id = ingredient["source_id"]

        if source is None or source_id is None:
            continue

        key = (source, source_id)
        groups.setdefault(key, []).append(ingredient)

    id_mapping = {}
    duplicate_ids = set()

    for key, records in groups.items():
        if len(records) < 2:
            continue

        records.sort(key=lambda r: r["id"])
        canonical = records[0]
        canonical_id = canonical["id"]

        for duplicate in records[1:]:
            duplicate_id = duplicate["id"]
            id_mapping[duplicate_id] = canonical_id
            duplicate_ids.add(duplicate_id)

        print(
            f"Deduplicating {key}: "
            f"keeping {canonical_id}, "
            f"merging {len(records) - 1} duplicate(s)"
        )

    # Merge translations, avoiding duplicate locales.
    existing_locales = {(row["ingredient_id"], row["locale"]) for row in locales}

    new_locales = []

    for row in locales:
        old_parent_id = row["ingredient_id"]

        if old_parent_id not in id_mapping:
            continue

        canonical_id = id_mapping[old_parent_id]
        locale_key = (canonical_id, row["locale"])

        if locale_key not in existing_locales:
            merged = dict(row)
            merged["ingredient_id"] = canonical_id
            new_locales.append(merged)
            existing_locales.add(locale_key)

    locales = [
        row for row in locales if row["ingredient_id"] not in duplicate_ids
    ] + new_locales

    # Redirect nutrient records to canonical ingredient IDs,
    # dropping nutrients the canonical ingredient already has.
    seen_nutrients = {
        (row["ingredient_id"], row["nutrient_id"])
        for row in nutrient_rows
        if row["ingredient_id"] not in duplicate_ids
    }

    merged_nutrient_rows = []

    for row in nutrient_rows:
        old_parent_id = row["ingredient_id"]

        if old_parent_id in id_mapping:
            canonical_id = id_mapping[old_parent_id]
            key = (canonical_id, row["nutrient_id"])

            if key in seen_nutrients:
                continue

            seen_nutrients.add(key)
            row["ingredient_id"] = canonical_id

        merged_nutrient_rows.append(row)

    nutrient_rows = merged_nutrient_rows

    # Remove duplicate ingredients.
    ingredients = [row for row in ingredients if row["id"] not in duplicate_ids]

    return ingredients, locales, nutrient_rows


load_dotenv()

DATABASE_URL = os.environ["SUPABASE_DATABASE_URL"]
SQLITE_PATH = os.getenv("SQLITE_PATH", "nutrition.db")

BATCH_SIZE = 500


def read_schema():
    """Read `schema.sql`, resolved next to this script rather than the cwd, so
    the tool works when invoked from anywhere (e.g. a deployed container)."""
    path = Path(os.getenv("SCHEMA_PATH", Path(__file__).resolve().parent / "schema.sql"))
    return path.read_text(encoding="utf-8")


def fetch_all(pg, query):
    with pg.cursor(row_factory=dict_row) as cursor:
        cursor.execute(query)
        return cursor.fetchall()


# Additive schema changes made after a column was introduced. `schema.sql` uses
# `CREATE TABLE IF NOT EXISTS`, so an existing catalogue keeps its old columns;
# this list keeps the tool working against a database built by an older release.
ADDED_COLUMNS = {
    "ingredients": {
        "serving_size": "REAL",
    },
}


def ensure_schema_columns(db):
    """Adds any column from `ADDED_COLUMNS` the database is missing."""
    for table, columns in ADDED_COLUMNS.items():
        existing = {row[1] for row in db.execute(f"PRAGMA table_info({table})")}

        for name, definition in columns.items():
            if name in existing:
                continue

            print(f"Adding column {table}.{name}...")
            db.execute(f"ALTER TABLE {table} ADD COLUMN {name} {definition}")



def migrate():
    print("Connecting to Supabase...")

    with psycopg.connect(DATABASE_URL) as pg:
        print("Connected to PostgreSQL.")

        print("Fetching ingredients...")
        ingredients = fetch_all(
            pg,
            """
            SELECT
                id,
                source::text AS source,
                source_id,
                barcode,
                brand,
                kcal,
                protein,
                carbs,
                fat,
                fiber,
                last_sync_at,
                created_at,
                updated_at
            FROM public.ingredients
            ORDER BY id
        """,
        )

        print("Fetching localized names...")
        locales = fetch_all(
            pg,
            """
            SELECT
                id,
                _parent_id AS ingredient_id,
                _locale::text AS locale,
                name
            FROM public.ingredients_locales
            ORDER BY id
        """,
        )

        print("Fetching nutrients...")
        nutrient_rows = fetch_all(
            pg,
            """
            SELECT
                id,
                _order AS sort_order,
                _parent_id AS ingredient_id,
                nutrient_id,
                name,
                amount,
                unit,
                category::text AS category
            FROM public.ingredients_nutrients
            ORDER BY _parent_id, _order
        """,
        )

        ingredients, locales, nutrient_rows = deduplicate_ingredients(
            ingredients,
            locales,
            nutrient_rows,
        )

    print("Supabase data fetched.")
    print(f"Ingredients: {len(ingredients)}")
    print(f"Locales: {len(locales)}")
    print(f"Nutrient records: {len(nutrient_rows)}")

    # Build normalized nutrient definitions.
    nutrient_definitions = {}

    for row in nutrient_rows:
        nutrient_id = row["nutrient_id"]

        definition = (
            row["name"],
            row["category"],
            row["unit"],
        )

        previous = nutrient_definitions.get(nutrient_id)

        if previous is not None and previous != definition:
            raise ValueError(
                f"Inconsistent nutrient definition: {nutrient_id}. "
                f"{previous} != {definition}"
            )

        nutrient_definitions[nutrient_id] = definition

    print(f"Unique nutrients: {len(nutrient_definitions)}")

    # Create/open SQLite.
    print(f"Opening SQLite: {SQLITE_PATH}")

    db = sqlite3.connect(SQLITE_PATH)
    db.execute("PRAGMA foreign_keys = ON")

    try:
        db.executescript(read_schema())
        ensure_schema_columns(db)

        with db:
            # Full refresh: safe to rerun without duplicate records.
            # Only the SQLite destination is cleared.
            db.execute("DELETE FROM ingredient_nutrients")
            db.execute("DELETE FROM ingredient_locales")
            db.execute("DELETE FROM nutrients")
            db.execute("DELETE FROM ingredients")

            print("Importing ingredients...")

            db.executemany(
                """
                INSERT INTO ingredients (
                    id, source, source_id, barcode, brand,
                    kcal, protein, carbs, fat, fiber,
                    last_sync_at, created_at, updated_at
                )
                VALUES (
                    :id, :source, :source_id, :barcode, :brand,
                    :kcal, :protein, :carbs, :fat, :fiber,
                    :last_sync_at, :created_at, :updated_at
                )
            """,
                [ingredient_row(row) for row in ingredients],
            )

            print("Importing locales...")

            db.executemany(
                """
                INSERT INTO ingredient_locales (
                    id, ingredient_id, locale, name
                )
                VALUES (
                    :id, :ingredient_id, :locale, :name
                )
            """,
                locales,
            )

            print("Importing nutrient definitions...")

            db.executemany(
                """
                INSERT INTO nutrients (
                    id, name, category, default_unit
                )
                VALUES (?, ?, ?, ?)
            """,
                [
                    (nutrient_id, *definition)
                    for nutrient_id, definition in nutrient_definitions.items()
                ],
            )

            print("Importing nutrient records...")

            db.executemany(
                """
                INSERT INTO ingredient_nutrients (
                    source_record_id,
                    sort_order,
                    ingredient_id,
                    nutrient_id,
                    amount,
                    unit
                )
                VALUES (
                    :id,
                    :sort_order,
                    :ingredient_id,
                    :nutrient_id,
                    :amount,
                    :unit
                )
            """,
                [
                    {key: to_sqlite_value(value) for key, value in row.items()}
                    for row in nutrient_rows
                ],
            )

            # Rebuild from scratch so the full-text index always matches the
            # imported names, then compact it.
            print("Rebuilding full-text search index...")

            db.execute(
                "INSERT INTO ingredient_locales_fts (ingredient_locales_fts) "
                "VALUES ('rebuild')"
            )
            db.execute(
                "INSERT INTO ingredient_locales_fts (ingredient_locales_fts) "
                "VALUES ('optimize')"
            )

        # Validate after transaction commits.
        print("\nValidating migration...")

        expected = {
            "ingredients": len(ingredients),
            "ingredient_locales": len(locales),
            "nutrients": len(nutrient_definitions),
            "ingredient_nutrients": len(nutrient_rows),
        }

        for table, count in expected.items():
            actual = db.execute(f"SELECT COUNT(*) FROM {table}").fetchone()[0]

            print(f"{table}: {actual}/{count}")

            if actual != count:
                raise RuntimeError(f"Count mismatch in {table}")

        foreign_key_errors = db.execute("PRAGMA foreign_key_check").fetchall()

        if foreign_key_errors:
            raise RuntimeError(f"Foreign key errors: {foreign_key_errors}")

        integrity = db.execute("PRAGMA integrity_check").fetchone()[0]

        if integrity != "ok":
            raise RuntimeError(f"SQLite integrity error: {integrity}")

        print("\nMigration completed successfully!")
        print(f"Database: {SQLITE_PATH}")

    finally:
        db.close()


if __name__ == "__main__":
    migrate()
