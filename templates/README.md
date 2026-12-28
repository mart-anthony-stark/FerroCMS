# Ferro project

Each file in `schemas/` defines a content type, served at `/api/<collectionName>`.

```sh
cp -n .env.example .env          # settings; only needed after a fresh clone
docker compose up -d --wait      # PostgreSQL; or point DATABASE_URL at your own
ferro start                      # apply migrations and serve the API
```

After editing a schema:

```sh
ferro check                      # validate the files, no database needed
ferro migrate --dry-run          # print the SQL that would run
ferro start                      # restart to apply it
```

The API has no authentication yet. Do not expose it publicly.
