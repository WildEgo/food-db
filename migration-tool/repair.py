"""Checks the SQLite catalogue for stale derived nutrition and repairs it.

Imports normally run every provider record through the same normalization as
the API, but rows written before a normalization rule existed keep their old
values: `migrate.py` copies the upstream numbers verbatim, and an on-demand
import never rewrites a record that is already stored.

`kcal = 0` is the usual case. Providers use zero for "not measured", so the
importer treats it as missing and derives energy from the macros with the
Atwater rule (`protein * 4 + carbs * 4 + fat * 9`). Rows imported before that
rule keep the zero — and its matching `energy-kj` nutrient with it.

The command only reports by default; pass `--fix` to write the corrected
values. Rows whose macros are all zero are left alone: their zero may be a
genuine value (water, salt, a supplement with no macros) and there is nothing
to derive from.

Usage:
    python3 repair.py                       # check SQLITE_PATH (nutrition.db)
    python3 repair.py --db nutrition.db     # check a specific database
    python3 repair.py --fix                 # write the corrections
"""

import argparse
import os
import sqlite3
import sys
from datetime import datetime, timezone

from dotenv import load_dotenv

# Nutrient id of the derived kilojoule amount, matching `nutrition::ENERGY_KJ`.
ENERGY_KJ = "268"

ROUND_DIGITS = 6


def atwater_kcal(protein, carbs, fat):
    """Energy from macros, rounded like the importer does."""
    return round(protein * 4.0 + carbs * 4.0 + fat * 9.0, ROUND_DIGITS)


def kj_from_kcal(kcal):
    return round(kcal * 4.184, ROUND_DIGITS)


STALE_QUERY = f"""
    SELECT
        i.id,
        i.source,
        i.source_id,
        i.kcal,
        i.protein,
        i.carbs,
        i.fat,
        i.updated_at,
        COALESCE(
            (SELECT l.name FROM ingredient_locales l
             WHERE l.ingredient_id = i.id
             ORDER BY l.locale = 'en' DESC, l.locale
             LIMIT 1),
            ''
        ) AS name,
        kj.amount AS kj_amount
    FROM ingredients i
    LEFT JOIN ingredient_nutrients kj
        ON kj.ingredient_id = i.id
       AND kj.nutrient_id = '{ENERGY_KJ}'
    WHERE COALESCE(i.kcal, 0) <= 0
       OR COALESCE(kj.amount, 0) <= 0
    ORDER BY i.id
"""


class StaleIngredient:
    def __init__(self, row, kcal=None, kilojoules=None):
        self.row = row
        self.kcal = kcal
        self.kilojoules = kilojoules

    @property
    def id(self):
        return self.row["id"]

    @property
    def label(self):
        name = self.row["name"]
        source = self.row["source"] or "custom"
        source_id = self.row["source_id"] or "-"
        return f"{self.id} ({source}/{source_id}): {name or '(unnamed)'}"


def find_stale(rows):
    """Returns the rows with a stale `kcal` and/or `energy-kj`, and what they
    should become. A row with nothing derivable is omitted, so a genuine zero
    (water, salt) is not reported."""
    stale = []

    for row in rows:
        kcal = row["kcal"] or 0.0
        macros = (row["protein"], row["carbs"], row["fat"])

        new_kcal = None
        if kcal <= 0 and all(value is not None for value in macros):
            candidate = atwater_kcal(*macros)
            if candidate > 0:
                new_kcal = candidate

        target_kcal = new_kcal if new_kcal is not None else kcal

        new_kj = None
        if target_kcal > 0 and (row["kj_amount"] or 0.0) <= 0:
            new_kj = kj_from_kcal(target_kcal)

        if new_kcal is not None or new_kj is not None:
            stale.append(StaleIngredient(row, kcal=new_kcal, kilojoules=new_kj))

    return stale


def energy_kj_unit(db):
    """Unit the catalogue stores for energy-kj; `nutrients` must have the entry
    before the foreign key lets us write an amount for it."""
    row = db.execute(
        "SELECT default_unit FROM nutrients WHERE id = ?", (ENERGY_KJ,)
    ).fetchone()

    return row[0] if row else None


def apply(db, stale, unit):
    now = datetime.now(timezone.utc).isoformat(timespec="seconds")
    fixed_kcal = 0
    fixed_kj = 0

    with db:
        for item in stale:
            if item.kcal is not None:
                db.execute(
                    "UPDATE ingredients SET kcal = ?, updated_at = ? WHERE id = ?",
                    (item.kcal, now, item.id),
                )
                fixed_kcal += 1

            if item.kilojoules is None:
                continue

            if unit is None:
                print(
                    f"  {item.label}: skipped energy-kj, "
                    f"nutrient {ENERGY_KJ} is missing from `nutrients`"
                )
                continue

            if item.row["kj_amount"] is None:
                db.execute(
                    """
                    INSERT INTO ingredient_nutrients (
                        source_record_id, sort_order, ingredient_id,
                        nutrient_id, amount, unit
                    )
                    VALUES (?, 0, ?, ?, ?, ?)
                    """,
                    (
                        f"repair:{item.id}:{ENERGY_KJ}",
                        item.id,
                        ENERGY_KJ,
                        item.kilojoules,
                        unit,
                    ),
                )
            else:
                # The row exists but still holds the provider's zero.
                db.execute(
                    """
                    UPDATE ingredient_nutrients
                       SET amount = ?, unit = ?
                     WHERE ingredient_id = ? AND nutrient_id = ?
                    """,
                    (item.kilojoules, unit, item.id, ENERGY_KJ),
                )

            fixed_kj += 1

    return fixed_kcal, fixed_kj


def resolve_db_path(cli_path):
    if cli_path:
        return cli_path

    return os.getenv("SQLITE_PATH", "nutrition.db")


def main():
    parser = argparse.ArgumentParser(
        description="Find stale derived energy and optionally repair it."
    )
    parser.add_argument(
        "--db",
        help="SQLite database path (default: SQLITE_PATH, or nutrition.db)",
    )
    parser.add_argument(
        "--fix",
        action="store_true",
        help="write the corrections instead of only reporting them",
    )
    args = parser.parse_args()

    load_dotenv()
    path = resolve_db_path(args.db)

    if not os.path.exists(path):
        sys.exit(f"database not found: {path}")

    db = sqlite3.connect(path)
    db.row_factory = sqlite3.Row
    db.execute("PRAGMA foreign_keys = ON")

    try:
        stale = find_stale(db.execute(STALE_QUERY).fetchall())
        total = db.execute("SELECT COUNT(*) FROM ingredients").fetchone()[0]

        print(f"Database: {path}")
        print(f"Ingredients: {total}")
        print(f"Stale rows: {len(stale)}")

        for item in stale:
            changes = []

            if item.kcal is not None:
                changes.append(f"kcal {item.row['kcal'] or 0.0} -> {item.kcal}")
            if item.kilojoules is not None:
                changes.append(
                    f"energy-kj {item.row['kj_amount'] or 0.0} -> {item.kilojoules}"
                )

            print(f"  {item.label}: {', '.join(changes)}")

        if not stale:
            print("Nothing to repair.")
            return

        if not args.fix:
            print("\nDry run: re-run with --fix to apply these changes.")
            return

        unit = energy_kj_unit(db)
        fixed_kcal, fixed_kj = apply(db, stale, unit)

        print(f"\nUpdated kcal: {fixed_kcal}")
        print(f"Updated energy-kj: {fixed_kj}")
    finally:
        db.close()


if __name__ == "__main__":
    main()
