# Food DB

A high-performance nutrition and ingredient service built on **Axum**, **SeaORM**, and **SQLite FTS5**. It serves a localized ingredient catalogue with macro filtering, barcode lookup, nutritional similarity search, and on-demand imports from Open Food Facts and USDA FoodData Central.

## Features

- **Localized Ingredients**: Names are stored per locale (`en`, `pt`, `es`, `fr`) and resolved from the `Accept-Language` header, complete with `Vary: Accept-Language`.
- **Fast Full-Text Search**: SQLite FTS5 indexes over localized names and brands. Search is accent- and case-insensitive (`acucar` matches `Açúcar`), matches every term as a token prefix (`yog lig` matches `Yogurt Light`), and ranks results with bm25.
- **Macro Filters & Sorting**: Bracket-style numeric bounds (`?protein[gte]=10&kcal[lte]=200`), brand filters, pagination, and sorting by `kcal`, `protein`, `carbs`, `fat` or `fiber`.
- **Barcode Lookup**: Exact GTIN-8/12/13/14 matching with check-digit validation; 12-digit codes are normalized to 13 digits.
- **External Fallback**: A local miss is answered inline by querying Open Food Facts (and USDA when configured), importing the hits, and returning ordinary ingredients with local ids. When local matches exist, the provider refresh runs in the background so the response is never delayed. Open Food Facts search hits carry no nutrient values in the search index, so each hit is resolved to its full product record before it is imported.
- **Nutritional Similarity**: Neighbours ranked by macro ratio (share of calories from each macro) or absolute totals, with a short-lived in-process cache.
- **Custom Ingredients**: Create and partially update ingredients, including per-nutrient amounts, without touching a provider.
- **HTTP Caching**: Strong `ETag` generation, `Cache-Control: public, max-age=60`, and conditional request handling (`304 Not Modified`) on the ingredient endpoints.
- **OpenAPI & Scalar Documentation**: Interactive documentation UI served at `/docs` with the raw schema at `/openapi.json`.

---

## API Endpoints

| Method | Path | Description |
|---|---|---|
| `GET` | `/health` | Liveness and database readiness check |
| `GET` | `/ingredients` | Search, filter, sort and paginate ingredients (fetches unknown barcodes/searches from the providers) |
| `POST` | `/ingredients` | Create a custom ingredient |
| `GET` | `/ingredients/lookup` | Look up one Open Food Facts product by barcode (`source=openfoodfacts&id=<barcode>`) or one USDA item by FDC id (`source=usda&id=<fdc_id>`) |
| `POST` | `/ingredients/batch` | Resolve up to 20 distinct barcode/FDC references at once, importing the missing ones |
| `GET` | `/ingredients/{id}` | Get an ingredient with its full nutrient breakdown |
| `PATCH` | `/ingredients/{id}` | Partially update an ingredient, its name or its nutrient amounts |
| `DELETE` | `/ingredients/{id}` | Delete an ingredient with its localized names and nutrient amounts |
| `GET` | `/ingredients/{id}/similar` | Find nutritionally similar ingredients |
| `GET` | `/docs` | Interactive Scalar API Reference |
| `GET` | `/openapi.json` | Generated OpenAPI 3.1 specification |
| `GET` | `/` | Permanent redirect to `/docs` |

---

## Ingredient Response Format

Calling `GET /ingredients/1141` returns:

```json
{
  "id": 1141,
  "name": "Yogurt Light",
  "brand": "Milka",
  "barcode": "7622202323102",
  "kcal": 57.0,
  "protein": 4.1,
  "carbs": 6.2,
  "fat": 1.2,
  "fiber": 0.0,
  "serving_size": 125.0,
  "serving_unit": null,
  "nutrients": [
    {
      "id": "sodium",
      "name": "Sodium",
      "category": "minerals",
      "amount": 0.06,
      "unit": "g"
    },
    {
      "id": "calcium",
      "name": "Calcium",
      "category": "minerals",
      "amount": 0.12,
      "unit": "g"
    }
  ]
}
```

`serving_size` is the gram weight of one serving when the provider reports one (`null` otherwise); it is stored as reported and no per-serving values are derived. `serving_unit` optionally names that serving (`"pill"`, `"scoop"`, ...), so a client can log counts instead of grams: one unit weighs exactly `serving_size` grams. The `nutrients` list always covers the whole nutrient catalogue, ordered by category and name: an amount the ingredient does not report is `0`, never missing. This holds for both provider imports and custom ingredients, so a client never has to guess which nutrient ids are present.

Nutrient keys are documented as enums in the OpenAPI schema, so generated clients get constants instead of free-form strings:

- `NutrientId`: every nutrient as a descriptive key (`"sodium"`, `"salt"`, `"vitamin-a-rae"`, `"sfa-4-0-butyric"`, `"omega-3"`, ...).
- `NutrientCategory`: `general`, `carbs`, `lipids`, `proteins`, `vitamins`, `minerals`.
- `NutrientUnit`: `g`, `mg`, `µg`, `kj`, `iu`.

The database keeps its numeric catalogue ids internally, so every key maps back one-to-one (`sodium` ↔ `307`, `salt` ↔ `10307`). Responses only expose the descriptive keys, and `PATCH /ingredients/{id}` still accepts the legacy numeric id besides the key. The API keeps working for a nutrient added upstream that is not in the enum yet; the enums describe the set to rely on today.

Serving weights are imported from Open Food Facts (`serving_quantity`, or a gram amount parsed from a label such as `1 tbsp (15 g)`) and USDA (`servingSize` when its unit is grams). Volume servings (ml) are ignored, since they do not describe a mass. Providers never report a `serving_unit`, so it is set by custom ingredients only. `PATCH /ingredients/{id}` accepts `serving_size` and `serving_unit`, and `null` clears either; a unit is rejected unless the ingredient ends up with a serving weight. The columns are added to an existing database on startup and by `food-db-migrate`.

List and search results use a slimmer shape without `nutrients`, wrapped in pagination metadata:

```json
{
  "data": [
    {
      "id": 1141,
      "name": "Yogurt Light",
      "brand": "Milka",
      "barcode": "7622202323102",
      "kcal": 57.0,
      "protein": 4.1,
      "carbs": 6.2,
      "fat": 1.2,
      "fiber": 0.0
    }
  ],
  "pagination": {
    "total": 1,
    "page": 1,
    "per_page": 20,
    "total_pages": 1
  }
}
```

`similarity_distance` is added to each item only on `/ingredients/{id}/similar`, and `serving_size`/`serving_unit` are included when the ingredient has them.

---

## Searching & Filtering

Endpoint: `GET /ingredients`

### Query Parameters

| Parameter | Description |
|---|---|
| `search` | Free-form name search (prefix matched, accent and case insensitive) or a GTIN/EAN barcode |
| `brand` | Case-insensitive brand filter (local results only) |
| `page` / `limit` | 1-based page number and page size (default `20`, max `100`) |
| `sort` | `kcal`, `protein`, `carbs`, `fat` or `fiber` (default: relevance, or `id` for a plain listing) |
| `order` | `asc` (default) or `desc` |
| `kcal[lte]` / `kcal[eq]` / `kcal[gte]` | Energy per 100 g bounds (`le`/`ge` accepted as aliases) |
| `protein[...]`, `carbs[...]`, `fat[...]`, `fiber[...]` | Same three bounds, per nutrient |

Empty searches become a plain browse; barcode-shaped queries are answered exactly and never fuzzily.

```bash
# High-protein, low-calorie search, best matches first
curl "http://localhost:8082/ingredients?search=milk&protein[gte]=6&kcal[lte]=120"

# Browse sorted by fiber, descending
curl "http://localhost:8082/ingredients?sort=fiber&order=desc"

# Barcode lookup
curl "http://localhost:8082/ingredients?search=7622202323102"

# Exact provider lookup: an Open Food Facts barcode or a USDA FDC id
curl "http://localhost:8082/ingredients/lookup?source=openfoodfacts&id=7622202323102"
curl "http://localhost:8082/ingredients/lookup?source=usda&id=170903"
```

---

## Batch Lookup

Endpoint: `POST /ingredients/batch`

Resolves many catalogue references in one request, for clients that sync a large export.
Each reference is an `ingredient_source` and `ingredient_source_id` pair: `openfoodfacts` with a
barcode, or `usda` with an FDC id. Both fields are required.

The request takes at most **20 distinct references**; repeats are dropped before the limit is
counted, so a client can send every row it has. A record already imported answers from the
database; a local miss is fetched from the provider and imported, so every food comes back with
its local id. The answer has two lists, both in the order sent: `ingredients` for the references
that resolved, and `missing` for the rest with `not_found`, `invalid` or `error`. One bad
reference never fails the batch.

```bash
curl -X POST http://localhost:8082/ingredients/batch \
  -H 'Content-Type: application/json' \
  -d '{"items": [
        {"source": "openfoodfacts", "id": "3017620422003"},
        {"source": "usda", "id": "170903"}
      ]}'
```

```json
{
  "requested": 2,
  "ingredients": [
    {
      "source": "openfoodfacts",
      "id": "3017620422003",
      "ingredient": { "id": 1589, "name": "Nutella", "kcal": 539.0, "nutrients": [] }
    }
  ],
  "missing": [
    {
      "source": "usda",
      "id": "170903",
      "status": "error",
      "message": "USDA search requires the USDA_API_KEY environment variable"
    }
  ]
}
```

A POST is used only because the request carries a list; the endpoint only reads and imports
catalogue records, so it needs no admin group.

## Similar Ingredients

Endpoint: `GET /ingredients/{id}/similar`

Query parameters: `mode`, `generic`, `page`, `limit`.

- `ratio` (default): compares the share of calories supplied by protein, carbs and fat. Ignores portion size, so two foods with the same macro split score `0.0` even if their energy density differs.
- `total`: compares absolute kcal, protein, carbs and fat per 100 g, weighting protein and fat above kcal and carbs.
- `generic=true`: ranks only USDA (generic) foods, excluding Open Food Facts branded records and custom entries. Pagination totals reflect the filtered set.

Lower `similarity_distance` means more similar. Results are cached in memory for 5 minutes and the whole cache is invalidated whenever records are imported or edited.

```bash
curl "http://localhost:8082/ingredients/1141/similar?mode=ratio&generic=true&limit=5"
```

```json
{
  "reference_id": 1141,
  "mode": "ratio",
  "data": [
    { "id": 1187, "name": "Skyr Natural", "brand": "Arla", "barcode": null, "kcal": 63.0, "protein": 11.0, "carbs": 4.0, "fat": 0.2, "fiber": 0.0, "similarity_distance": 0.0412 }
  ],
  "pagination": { "total": 217, "page": 1, "per_page": 5, "total_pages": 44 }
}
```

---

## Creating & Updating Ingredients

`POST /ingredients` stores a custom record (`source = "custom"`) and returns `201` with the created ingredient in the detail shape and its id in the `Location` header:

```bash
curl -X POST http://localhost:8082/ingredients \
  -H 'Content-Type: application/json' \
  -H 'Accept-Language: pt' \
  -H 'Remote-Groups: food-admin' \
  -d '{"name":"Granola caseira","brand":"Cozinha","kcal":410,"protein":9.5,"carbs":63,"fat":14,"fiber":5.2}'
```

Supplements and other items consumed by count can use a custom serving. Because nutrition is stored per 100 g, enter the label values (per pill) as the per-100 g values and declare one pill as a 100 g serving:

```bash
curl -X POST http://localhost:8082/ingredients \
  -H 'Content-Type: application/json' \
  -H 'Remote-Groups: food-admin' \
  -d '{"name":"Vitamin D 1000 IU","serving_unit":"pill","serving_size":100,"kcal":2,"protein":0,"carbs":0,"fat":0}'
```

Clients can then offer "1 pill" or "2 pills" and multiply by `serving_size / 100`. `serving_unit` requires a `serving_size`.

`PATCH /ingredients/{id}` is a partial update: omitted fields keep their value, while `null` clears `brand`/`barcode`/`serving_unit`/`serving_size` and removes a nutrient amount.

```bash
curl -X PATCH http://localhost:8082/ingredients/1141 \
  -H 'Content-Type: application/json' \
  -H 'Remote-Groups: food-admin' \
  -d '{"brand":null,"nutrients":[{"id":"sodium","amount":0.04}]}'
```

`DELETE /ingredients/{id}` removes the ingredient, its localized names and its nutrient amounts, and answers `204 No Content` (`404` when the id is unknown):

```bash
curl -X DELETE http://localhost:8082/ingredients/1141 \
  -H 'Remote-Groups: food-admin'
```

Deleting an imported record is permanent locally, but a later search or barcode lookup can import it again from the provider.

### Authorization

Reads are public; create, update and delete are guarded by forward auth. The reverse proxy (Caddy with caddy-security, Traefik, nginx `auth_request`, ...) authenticates the user and forwards the result as `Remote-Groups`; the API requires that header to contain `food-admin` and answers `403` otherwise. The proxy must overwrite `Remote-*` headers on every incoming request, otherwise a client could grant itself access by sending them directly.

Errors use a single JSON envelope, `{"error": "..."}`, with `400` for invalid payloads, `403` for a missing admin group, `404` for missing ingredients, `409` for a barcode already in use, `502` when a provider fails and `503` when the database is unavailable.

---

## Localization Support

Clients specify their preferred locale via the `Accept-Language` HTTP header. The highest-`q` supported language wins, and `pt-PT` falls back to `pt`.

```bash
# English (default)
curl -H "Accept-Language: en" http://localhost:8082/ingredients?search=milk

# Portuguese
curl -H "Accept-Language: pt" http://localhost:8082/ingredients?search=milk

# Spanish
curl -H "Accept-Language: es" http://localhost:8082/ingredients?search=milk

# French
curl -H "Accept-Language: fr" http://localhost:8082/ingredients?search=milk
```

Supported locales: `en`, `pt`, `es`, `fr`. The ingredient `name` is translatable:
a plain string is written in the request's own language (`Accept-Language`),
while `{"i18n_key": "pt", "translation": "Leite"}` targets a specific locale.
Send a list of those objects to write several locales in one request. Only the
targeted translations are added or updated; the others are left alone.

Add `?translations=all` to `GET /ingredients` to embed every stored name in
each result, so a sync script can translate only the gaps instead of overwriting
existing work:

```json
{
  "data": [
    {
      "id": 1,
      "name": "Whole Milk",
      "translations": { "en": "Whole Milk", "pt": "Leite Inteiro" }
    }
  ]
}
```

A locale that is absent has not been translated yet.

---

## Data Sources & Importing

- **Open Food Facts** answers barcode lookups and free-text searches; no key is required.
- **USDA FoodData Central** is used as a second search pass when Open Food Facts returns nothing. It needs `USDA_API_KEY`: without it those endpoints report that they are unavailable rather than failing with a generic upstream error.

Imported records are normalized into the local schema and given a local id, so search results, details and similarity all keep working offline afterwards. Provider lookups run at most once per query per 10 minutes, and a failing provider never surfaces as a broken search.

### Nutrient Normalization

Both providers are converted to one canonical vocabulary before they are stored, so a USDA and an Open Food Facts record expose the same nutrient ids, names and units per 100 g. Every import then pre-calculates the values a provider omitted and stores them alongside the reported ones (a reported value always wins):

- **Energy**: kcal from kJ, or the Atwater estimate (`4/4/9`) when only macros are known, plus the matching kJ value.
- **Sodium ↔ salt**: salt is `sodium × 2.5 / 1000`, sodium is `salt × 400`, so EU labels (salt) and US labels (sodium) are comparable.
- **Protein**: derived from nitrogen with the standard `× 6.25` factor when protein is not reported.
- **Folate**: total folate from food folate + folic acid, and folate DFE (`food folate + 1.7 × folic acid`) when absent.
- **Vitamin A**: RAE from IU (`× 0.3`) or beta-carotene (`÷ 12`).
- **Fatty acids**: total sugars, saturated fat, monounsaturated fat and polyunsaturated fat from their individual components, plus Omega-3, Omega-6 and Omega-9 aggregates.

Open Food Facts keys are mapped onto the same ids, including monounsaturated/polyunsaturated fat, Omega-3/6/9, starch, water, the B vitamins and the common minerals. The Omega aggregates are seeded into the `nutrients` table on startup.

The catalogue can be refreshed in bulk from the upstream Postgres database with the bundled `food-db-migrate` tool (see below). Rows imported before a normalization rule existed can be brought in line with `food-db-repair` (see [Repairing Stale Data](#repairing-stale-data)).

---

## Running and Testing

```bash
cargo build --release
cargo run
```

The server listens on `http://0.0.0.0:8082` and opens `sqlite://nutrition.db` in the working directory in WAL mode. Environment variables:

| Variable | Default | Purpose |
|---|---|---|
| `USDA_API_KEY` | empty | Enables USDA FoodData Central results |
| `RUST_LOG` | `warn,food_db=debug,tower_http=debug` | Log filter |

### Run Tests

```bash
cargo test
cargo clippy -- -D warnings
cargo fmt --check
```

### Benchmarks

`scripts/bench.sh` measures p50/p95/max latency for a running instance on the endpoints that should stay in the sub-10 ms range:

```bash
./scripts/bench.sh http://localhost:8082 40
```

---

## Docker & Deployment Setup

### Docker Compose

Run the API with persistent volume storage:

```bash
docker compose up -d --build
```

The server will be available on `http://localhost:8082` (override with `PORT`). The SQLite catalogue lives in the `food-db-data` volume, so imported ingredients survive restarts and redeploys, and the schema is created automatically on first start. Set `USDA_API_KEY` in a `.env` file next to `docker-compose.yml` to enable USDA results.

Refresh the catalogue from the upstream Postgres database (the image bundles the migration tool as `food-db-migrate`):

```bash
docker compose run --rm -e SUPABASE_DATABASE_URL=... api food-db-migrate
```

### Repairing Stale Data

Imports normalize records as they are written, but rows stored before a normalization rule existed keep their old values, and an on-demand import never rewrites an ingredient that is already local. `food-db-repair` finds those rows and corrects them:

- `kcal` of 0 while the macros allow the Atwater estimate (`protein × 4 + carbs × 4 + fat × 9`);
- a missing or 0 `energy-kj` amount while kcal is known (`kcal × 4.184`).

A macros-only zero (`water`, `salt`, supplements) is left alone, since there is nothing to derive. The command only reports by default and writes with `--fix`:

```bash
# Check the local catalogue
python3 migration-tool/repair.py --db nutrition.db

# Apply the corrections, or run it against a deployed instance
docker compose run --rm api food-db-repair --fix
```

The database path defaults to `SQLITE_PATH` (then `nutrition.db`), so the container command reads the catalogue on the data volume.

Seed an existing catalogue by copying a prepared SQLite file into the volume:

```bash
docker compose down
docker run --rm -v food-db_food-db-data:/data -v "$PWD:/src" debian:bookworm-slim \
  cp /src/nutrition.db /data/nutrition.db
docker compose up -d
```

### Off-site Backups with Litestream

The `docker-compose.yml` includes an optional `litestream` backup profile configured for Tigris, Filebase, and Supabase Storage. Litestream allows one replica per database, so every configured destination runs as its own process in the container:

```bash
# Start with live replication
docker compose --profile backup up -d
docker compose logs -f litestream

# Restore from a backup target (the API must be stopped, or it keeps writing;
# note --no-deps, otherwise `run` starts the API again through depends_on)
docker compose stop api
docker compose --profile backup run --rm --no-deps litestream restore filebase
docker compose start api
```

Credentials and an example `.env` layout are in [`.env.example`](.env.example).

### GitHub Actions Workflows

- [`.github/workflows/docker.yml`](.github/workflows/docker.yml): Multi-platform build matrix (`linux/amd64`, `linux/arm64` native, `linux/arm/v7` cross-compiled) pushing directly to GitHub Container Registry (`ghcr.io`) with per-architecture registry caching and digest manifest merging.

---

## Project Layout

```
src/
  main.rs              Router, handlers, OpenAPI document
  database.rs          SQLite connection tuning (WAL, mmap, ANALYZE)
  middlewares/         Locale resolution, forward-auth guard and ETag/cache headers
  services/
    ingredients.rs     Search, detail, create and update
    nutrition.rs       Canonical nutrients, unit conversion and derivation
    remote.rs          Open Food Facts / USDA fallback and import
    similarity.rs      Neighbour ranking and its cache
  sql/                 Query text as standalone .sql files, embedded at compile time
  entities/            SeaORM models
migration-tool/        Postgres -> SQLite migration, stale-data repair and schema.sql
docker/                Entrypoints for the API and Litestream
scripts/bench.sh       Latency benchmark
```
