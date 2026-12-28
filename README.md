# Ferro

A file-based headless CMS in Rust. Each `schemas/*.json` file becomes a
database table and a REST endpoint. Entries are stored in SQLite by default, or in
PostgreSQL. See [project.md](project.md) for the design and roadmap.

**Status:** Phase 1. Entries can be created, listed and fetched. There is no
authentication yet, so do not expose the server publicly.

## Prerequisites

- **Rust 1.94 or newer**, with a C compiler, to build Ferro
- Optionally **PostgreSQL**; without it, Ferro uses a local SQLite file. See
  [Databases](#databases)

### Rust on macOS and Linux

Install a C compiler first:

```sh
xcode-select --install                                         # macOS
sudo apt update && sudo apt install -y build-essential curl    # Debian/Ubuntu
```

Then install Rust with [rustup](https://rustup.rs):

```sh
curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh
. "$HOME/.cargo/env"      # or open a new terminal
cargo --version
```

If Rust is already installed but older than 1.94, run `rustup update stable`. If `cargo`
is not found in new terminals, add `. "$HOME/.cargo/env"` to `~/.zshrc` or `~/.bashrc`.

### Rust on Windows

In PowerShell, install the Visual Studio C++ Build Tools, then Rust:

```powershell
winget install --id Microsoft.VisualStudio.2022.BuildTools -e --override "--wait --passive --add Microsoft.VisualStudio.Workload.VCTools --includeRecommended"
winget install --id Rustlang.Rustup -e
```

Open a new PowerShell window and check the version, which must be 1.94 or newer:

```powershell
rustup default stable
cargo --version
```

If it is older, run `rustup update stable`.

## Quick start

Ferro is not published yet, so install it from a checkout of this repository:

```sh
cargo install --path .
ferro --help
```

These commands are the same in PowerShell. Then create a project anywhere:

```sh
ferro new my-blog
cd my-blog
ferro start
```

In a second terminal, create an entry and list the entries:

```sh
curl localhost:3000/api/articles -H 'content-type: application/json' \
  -d '{"title": "Hello Ferro", "body": "First post"}'
curl -g 'localhost:3000/api/articles?pagination[page]=1&pagination[pageSize]=10'
```

In PowerShell:

```powershell
$entry = @{ title = "Hello Ferro"; body = "First post" } | ConvertTo-Json
Invoke-RestMethod http://localhost:3000/api/articles -Method Post -ContentType "application/json" -Body $entry
Invoke-RestMethod "http://localhost:3000/api/articles?pagination[page]=1&pagination[pageSize]=10"
```

## Databases

`DATABASE_URL` selects the database:

| URL | Database |
| :--- | :--- |
| not set | SQLite, in `ferro.db` in the working directory |
| `sqlite://path/to/file.db` | SQLite, in that file; created if missing |
| `postgres://user:password@host/name` | PostgreSQL |

SQLite needs no setup and suits development and single-server sites. Use PostgreSQL to
run several servers against one database. If `DATABASE_URL` points at a PostgreSQL that
cannot be reached, Ferro stops with an error; it never falls back to SQLite. Entries are
not copied when you switch.

### PostgreSQL

Uncomment `DATABASE_URL` in the project's `.env`, which matches the bundled
`docker-compose.yml`, then run:

```sh
docker compose up -d --wait
ferro start
```

For this, first install [Docker Desktop](https://docs.docker.com/get-started/get-docker/),
[OrbStack](https://orbstack.dev) (macOS) or Docker Engine with the Compose plugin, and
start it. On Windows, use Docker Desktop with its default WSL 2 backend and Linux
containers: `winget install --id Docker.DockerDesktop -e`. The bundled file runs
PostgreSQL 16 on port 5433. Check that Docker is running:

```sh
docker info
docker compose version
```

Without Docker, create a database on your own server and point `DATABASE_URL` at it:

```sh
createdb my_blog
```

On Windows, `createdb` is in PostgreSQL's `bin` folder, which is usually not on the PATH:

```powershell
& "C:\Program Files\PostgreSQL\16\bin\createdb.exe" -U postgres my_blog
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
| `--database-url` | `DATABASE_URL` | `sqlite://ferro.db` |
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
cargo run -- start       # uses ./ferro.db

createdb ferro_test
cargo test               # runs the integration tests on both databases
cargo test sqlite        # without PostgreSQL
```

Set `FERRO_TEST_DATABASE_URL` to test against a different PostgreSQL database.
