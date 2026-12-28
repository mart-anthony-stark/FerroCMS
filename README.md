# Ferro

A file-based headless CMS in Rust. Each `schemas/*.json` file becomes a PostgreSQL
table and a REST endpoint. See [project.md](project.md) for the design and roadmap.

**Status:** Phase 1. Entries can be created, listed and fetched. There is no
authentication yet, so do not expose the server publicly.

## Quick start

Ferro is not published yet, so install it from a checkout (needs Rust):

```sh
cargo install --path .
```

Then create a project anywhere:

```sh
ferro new my-blog
cd my-blog
docker compose up -d --wait   # or set DATABASE_URL in .env
ferro start
```

```sh
curl localhost:3000/api/articles -H 'content-type: application/json' \
  -d '{"title": "Hello Ferro", "body": "First post"}'
curl -g 'localhost:3000/api/articles?pagination[page]=1&pagination[pageSize]=10'
```

## Commands

| Command | |
| :--- | :--- |
| `ferro new <path>` | Create a new project |
| `ferro start` | Apply migrations and serve the API |
| `ferro check` | Validate the schema files, without a database |
| `ferro migrate` | Apply migrations and exit |
| `ferro migrate --dry-run` | Print the SQL that would run |

Settings can be flags, environment variables or lines in `.env`, in that order:

| Flag | Variable | Default |
| :--- | :--- | :--- |
| `--database-url` | `DATABASE_URL` | required |
| `--schemas-dir` | `FERRO_SCHEMAS_DIR` | `./schemas` |
| `--host` | `FERRO_HOST` | `127.0.0.1` |
| `--port` | `FERRO_PORT` | `3000` |

## Schemas

Attribute types: `string`, `text`, `richtext`, `email`, `uid`, `enumeration` (with an
`enum` list), `integer`, `biginteger`, `float`, `decimal`, `boolean`, `date`,
`datetime` and `json`. `relation` and `draftAndPublish` are accepted but have no
effect yet; the server logs a warning at startup.

Tables are migrated at startup. Migrations create tables and add columns; they never
drop either, never change a column's type, and never touch a table Ferro did not create.

## Development

```sh
createdb ferro_dev
DATABASE_URL=postgres://localhost/ferro_dev cargo run -- start

createdb ferro_test
cargo test
```

Set `FERRO_TEST_DATABASE_URL` to test against a different database.
