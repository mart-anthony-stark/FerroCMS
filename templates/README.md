# Ferro project

Each file in `schemas/` defines a content type, served at `/api/<collectionName>`.

```sh
cp -n .env.example .env          # settings; only needed after a fresh clone
ferro start                      # apply migrations and serve the API
```

Entries are stored in `ferro.db`, an SQLite file. To use PostgreSQL instead, uncomment
`DATABASE_URL` in `.env` and run `docker compose up -d --wait`, or point `DATABASE_URL`
at your own server. Existing entries are not copied over.

After editing a schema:

```sh
ferro check                      # validate the files, no database needed
ferro migrate --dry-run          # print the SQL that would run
ferro start                      # restart to apply it
```

The API has no authentication yet. Do not expose it publicly.
