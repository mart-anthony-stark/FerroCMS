//! Runs against real databases. Each test gets its own SQLite file, and its own
//! PostgreSQL schema in `FERRO_TEST_DATABASE_URL` (default
//! `postgres://localhost/ferro_test`).

use std::{
    env, fs,
    str::FromStr,
    sync::{Arc, RwLock},
};

use axum::{
    Router,
    body::Body,
    http::{Request, StatusCode, header},
};
use chrono::{DateTime, Utc};
use ferro::{
    api::{self, AppState},
    db::{Database, migrator},
    schema::{parser, registry::SchemaRegistry},
};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use sqlx::{
    AssertSqlSafe,
    postgres::{PgConnectOptions, PgPoolOptions},
};
use tower::ServiceExt;
use uuid::Uuid;

/// Runs every test against both databases.
macro_rules! tests {
    ($($name:ident),* $(,)?) => {
        mod postgres {
            $(#[tokio::test]
            async fn $name() {
                super::$name(super::TestDb::postgres().await).await;
            })*
        }
        mod sqlite {
            $(#[tokio::test]
            async fn $name() {
                super::$name(super::TestDb::sqlite().await).await;
            })*
        }
    };
}

tests![
    bundled_articles_work_end_to_end,
    every_field_type_round_trips,
    bad_requests_get_json_errors,
    migrations_are_additive_and_repeatable,
    pending_lists_migrations_without_applying_them,
    refuses_unsafe_migrations,
    replicas_can_start_together,
    timestamps_can_be_enabled_later,
];

struct TestDb {
    database: Database,
    /// The PostgreSQL schema, or the directory of the SQLite file.
    location: String,
}

impl TestDb {
    async fn postgres() -> Self {
        let url = env::var("FERRO_TEST_DATABASE_URL")
            .unwrap_or_else(|_| "postgres://localhost/ferro_test".into());
        let schema = format!("test_{}", Uuid::new_v4().simple());
        let options = PgConnectOptions::from_str(&url)
            .unwrap()
            .options([("search_path", &schema)]);
        let pool = PgPoolOptions::new()
            .max_connections(4)
            .connect_with(options)
            .await
            .expect("these tests need PostgreSQL, see FERRO_TEST_DATABASE_URL");
        let db = Self {
            database: Database::Postgres(pool),
            location: schema,
        };
        db.execute(&format!("CREATE SCHEMA {}", db.location)).await;
        db
    }

    async fn sqlite() -> Self {
        let dir = format!("{}/{}", env!("CARGO_TARGET_TMPDIR"), Uuid::new_v4());
        fs::create_dir_all(&dir).unwrap();
        let url = format!("sqlite://{dir}/test.db");
        Self {
            database: Database::connect(&url).await.unwrap(),
            location: dir,
        }
    }

    async fn execute(&self, sql: &str) {
        let sql = AssertSqlSafe(sql.to_owned());
        match &self.database {
            Database::Postgres(pool) => {
                sqlx::raw_sql(sql).execute(pool).await.unwrap();
            }
            Database::Sqlite(pool) => {
                sqlx::raw_sql(sql).execute(pool).await.unwrap();
            }
        }
    }

    async fn fetch_string(&self, sql: &'static str) -> String {
        match &self.database {
            Database::Postgres(pool) => sqlx::query_scalar(sql).fetch_one(pool).await.unwrap(),
            Database::Sqlite(pool) => sqlx::query_scalar(sql).fetch_one(pool).await.unwrap(),
        }
    }

    async fn drop(self) {
        match &self.database {
            Database::Postgres(_) => {
                self.execute(&format!("DROP SCHEMA {} CASCADE", self.location))
                    .await;
            }
            Database::Sqlite(pool) => {
                pool.close().await;
                fs::remove_dir_all(&self.location).unwrap();
            }
        }
    }

    async fn migrate(&self, attributes: Value) -> anyhow::Result<Router> {
        let source = json!({
            "collectionName": "things",
            "singularName": "thing",
            "displayName": "Thing",
            "attributes": attributes,
        });
        self.app(SchemaRegistry::new([parser::parse(&source.to_string())?])?)
            .await
    }

    async fn app(&self, registry: SchemaRegistry) -> anyhow::Result<Router> {
        migrator::migrate(&self.database, &registry).await?;
        Ok(api::router(AppState {
            database: self.database.clone(),
            registry: Arc::new(RwLock::new(registry)),
        }))
    }
}

async fn send(app: &Router, request: Request<Body>) -> (StatusCode, Value) {
    let response = app.clone().oneshot(request).await.unwrap();
    let status = response.status();
    let body = response.into_body().collect().await.unwrap().to_bytes();
    (status, serde_json::from_slice(&body).unwrap())
}

async fn get(app: &Router, uri: &str) -> (StatusCode, Value) {
    send(app, Request::get(uri).body(Body::empty()).unwrap()).await
}

async fn post(app: &Router, uri: &str, payload: Value) -> (StatusCode, Value) {
    let request = Request::post(uri)
        .header(header::CONTENT_TYPE, "application/json")
        .body(payload.to_string().into())
        .unwrap();
    send(app, request).await
}

async fn bundled_articles_work_end_to_end(db: TestDb) {
    let app = db
        .app(SchemaRegistry::load("schemas".as_ref()).unwrap())
        .await
        .unwrap();
    let article = json!({"title": "Hello, Wörld!", "body": "Text"});

    let (status, created) = post(&app, "/api/articles", article.clone()).await;
    assert_eq!(status, StatusCode::CREATED, "{created}");
    assert_eq!(created["data"]["slug"], "hello-world");
    assert_eq!(created["data"]["views"], 0);
    assert!(created["data"]["created_at"].is_string());

    // A generated slug avoids collisions, an explicit one reports them.
    let (status, second) = post(&app, "/api/articles", article).await;
    assert_eq!(status, StatusCode::CREATED, "{second}");
    let slug = second["data"]["slug"].as_str().unwrap();
    assert!(slug.starts_with("hello-world-"), "{slug}");
    let explicit = json!({"title": "Other", "body": "Text", "slug": "hello-world"});
    let (status, _) = post(&app, "/api/articles", explicit).await;
    assert_eq!(status, StatusCode::CONFLICT);

    let id = &created["data"]["id"];
    let (status, found) = get(&app, &format!("/api/articles/{id}")).await;
    assert_eq!((status, &found["data"]), (StatusCode::OK, &created["data"]));

    let (_, page) = get(
        &app,
        "/api/articles?pagination[page]=2&pagination[pageSize]=1",
    )
    .await;
    assert_eq!(page["data"], json!([second["data"]]));
    assert_eq!(
        page["meta"]["pagination"],
        json!({"page": 2, "pageSize": 1, "pageCount": 2, "total": 2})
    );
    db.drop().await;
}

async fn every_field_type_round_trips(db: TestDb) {
    let app = db
        .migrate(json!({
            "string": {"type": "string"},
            "text": {"type": "text"},
            "richtext": {"type": "richtext"},
            "email": {"type": "email"},
            "uid": {"type": "uid"},
            "status": {"type": "enumeration", "enum": ["open", "closed"]},
            "integer": {"type": "integer"},
            "big": {"type": "biginteger"},
            "float": {"type": "float"},
            "price": {"type": "decimal"},
            "flag": {"type": "boolean"},
            "day": {"type": "date"},
            "moment": {"type": "datetime"},
            "extra": {"type": "json"},
        }))
        .await
        .unwrap();
    let payload = json!({
        "string": "'; DROP TABLE things; --",
        "text": "t",
        "richtext": "# r",
        "email": "a@example.com",
        "uid": "a-b",
        "status": "open",
        "integer": -5,
        "big": 9_007_199_254_740_993_i64,
        "float": 1.5,
        "price": 19.99,
        "flag": true,
        "day": "2026-02-28",
        "moment": "2026-02-28T10:00:00.000Z",
        "extra": {"nested": [1, null]},
    });

    let (status, body) = post(&app, "/api/things", payload.clone()).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    for (name, value) in payload.as_object().unwrap() {
        assert_eq!(&body["data"][name], value, "{name}");
    }

    let nulls: Value = payload
        .as_object()
        .unwrap()
        .keys()
        .map(|name| (name.clone(), Value::Null))
        .collect::<serde_json::Map<_, _>>()
        .into();
    let (status, body) = post(&app, "/api/things", nulls).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let (status, body) = post(&app, "/api/things", json!({})).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    assert_eq!(body["data"]["string"], Value::Null);
    db.drop().await;
}

async fn bad_requests_get_json_errors(db: TestDb) {
    let app = db
        .migrate(json!({"name": {"type": "string", "required": true}}))
        .await
        .unwrap();

    let (status, body) = post(&app, "/api/things", json!({"nope": 1})).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["error"]["name"], "ValidationError");
    assert_eq!(body["error"]["details"].as_array().unwrap().len(), 2);

    for payload in [json!([]), json!({"name": "nul \u{0}"})] {
        let (status, body) = post(&app, "/api/things", payload).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    }
    let malformed = Request::post("/api/things")
        .header(header::CONTENT_TYPE, "application/json")
        .body("{".into())
        .unwrap();
    assert_eq!(send(&app, malformed).await.0, StatusCode::BAD_REQUEST);

    for (uri, expected) in [
        ("/api/unknown", StatusCode::NOT_FOUND),
        ("/api/_ferro_collections", StatusCode::NOT_FOUND),
        ("/api/things/1", StatusCode::NOT_FOUND),
        ("/api/things/abc", StatusCode::NOT_FOUND),
        ("/elsewhere", StatusCode::NOT_FOUND),
        ("/api/things?pagination[page]=0", StatusCode::BAD_REQUEST),
        (
            "/api/things?pagination[pageSize]=101",
            StatusCode::BAD_REQUEST,
        ),
        ("/api/things?filters[name]=x", StatusCode::BAD_REQUEST),
        ("/api/things?pagination[page]=4294967295", StatusCode::OK),
    ] {
        let (status, body) = get(&app, uri).await;
        assert_eq!(status, expected, "{uri}: {body}");
    }
    db.drop().await;
}

async fn migrations_are_additive_and_repeatable(db: TestDb) {
    let before = json!({"name": {"type": "string"}, "old": {"type": "string", "required": true}});
    let app = db.migrate(before.clone()).await.unwrap();
    let _ = db.migrate(before).await.unwrap();
    let entry = json!({"name": "a", "old": "kept"});
    post(&app, "/api/things", entry.clone()).await;

    // Adds columns with backfilled defaults and drops a required attribute.
    let after = json!({
        "name": {"type": "string", "unique": true},
        "views": {"type": "integer", "default": 7},
        "note": {"type": "string", "default": "it's"},
        "day": {"type": "date", "default": "2026-01-02"},
        "moment": {"type": "datetime", "default": "2026-01-02T03:04:05.000Z"},
        "price": {"type": "decimal", "default": 1.25},
        "tags": {"type": "json", "default": ["it's"]},
    });
    let app = db.migrate(after.clone()).await.unwrap();
    let _ = db.migrate(after.clone()).await.unwrap();
    let (_, body) = get(&app, "/api/things/1").await;
    for name in ["views", "note", "day", "moment", "price", "tags"] {
        assert_eq!(body["data"][name], after[name]["default"], "{name}");
    }
    let (status, _) = post(&app, "/api/things", json!({"name": "a"})).await;
    assert_eq!(status, StatusCode::CONFLICT);
    let (status, _) = post(&app, "/api/things", json!({"name": "b"})).await;
    assert_eq!(status, StatusCode::CREATED);

    // Turning `unique` off lifts the constraint; removed attributes keep their data.
    let app = db
        .migrate(json!({"name": {"type": "string"}}))
        .await
        .unwrap();
    let (status, _) = post(&app, "/api/things", json!({"name": "a"})).await;
    assert_eq!(status, StatusCode::CREATED);
    let old: String = db.fetch_string("SELECT old FROM things WHERE id = 1").await;
    assert_eq!(old, "kept");
    db.drop().await;
}

async fn pending_lists_migrations_without_applying_them(db: TestDb) {
    let registry = SchemaRegistry::load("schemas".as_ref()).unwrap();

    let pending = migrator::pending(&db.database, &registry).await.unwrap();
    assert!(
        pending
            .iter()
            .any(|s| s.contains("CREATE TABLE \"articles\""))
    );
    // Nothing was applied, so the answer is the same.
    let again = migrator::pending(&db.database, &registry).await.unwrap();
    assert_eq!(again, pending);

    migrator::migrate(&db.database, &registry).await.unwrap();
    let pending = migrator::pending(&db.database, &registry).await.unwrap();
    assert_eq!(pending, Vec::<String>::new());
    db.drop().await;
}

async fn refuses_unsafe_migrations(db: TestDb) {
    db.execute("CREATE TABLE things (id integer)").await;
    let error = db
        .migrate(json!({"a": {"type": "string"}}))
        .await
        .unwrap_err();
    assert!(format!("{error:#}").contains("not created by Ferro"));
    db.execute("DROP TABLE things").await;

    let _ = db.migrate(json!({"a": {"type": "string"}})).await.unwrap();
    let error = db
        .migrate(json!({"b": {"type": "string"}, "a": {"type": "integer"}}))
        .await
        .unwrap_err();
    assert!(format!("{error:#}").contains("not changed automatically"));
    db.drop().await;
}

async fn replicas_can_start_together(db: TestDb) {
    let attributes = json!({"a": {"type": "string", "unique": true}});
    let (x, y, z) = tokio::join!(
        db.migrate(attributes.clone()),
        db.migrate(attributes.clone()),
        db.migrate(attributes),
    );
    for result in [x, y, z] {
        let _ = result.unwrap();
    }
    db.drop().await;
}

async fn timestamps_can_be_enabled_later(db: TestDb) {
    let registry = |timestamps: bool| {
        let source = json!({
            "collectionName": "things",
            "singularName": "thing",
            "displayName": "Thing",
            "options": {"timestamps": timestamps},
            "attributes": {"a": {"type": "string"}},
        });
        SchemaRegistry::new([parser::parse(&source.to_string()).unwrap()]).unwrap()
    };
    let app = db.app(registry(false)).await.unwrap();
    // Without timestamps, an empty entry has no columns to insert at all.
    let (status, body) = post(&app, "/api/things", json!({})).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");

    let app = db.app(registry(true)).await.unwrap();
    let (status, body) = post(&app, "/api/things", json!({"a": "x"})).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let (_, body) = get(&app, "/api/things").await;
    for entry in body["data"].as_array().unwrap() {
        for name in ["created_at", "updated_at"] {
            let time = entry[name].as_str().unwrap();
            assert!(time.parse::<DateTime<Utc>>().is_ok(), "{time}");
        }
    }

    let app = db.app(registry(false)).await.unwrap();
    let (status, body) = post(&app, "/api/things", json!({})).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    db.drop().await;
}
