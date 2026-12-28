//! Runs against a real PostgreSQL. Each test gets its own PostgreSQL schema in
//! `FERRO_TEST_DATABASE_URL` (default `postgres://localhost/ferro_test`).

use std::{
    env,
    str::FromStr,
    sync::{Arc, RwLock},
};

use axum::{
    Router,
    body::Body,
    http::{Request, StatusCode, header},
};
use ferro::{
    api::{self, AppState},
    db::migrator,
    schema::{parser, registry::SchemaRegistry},
};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use sqlx::{
    AssertSqlSafe, PgPool,
    postgres::{PgConnectOptions, PgPoolOptions},
};
use tower::ServiceExt;
use uuid::Uuid;

struct TestDb {
    pool: PgPool,
    schema: String,
}

impl TestDb {
    async fn new() -> Self {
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
            .expect("tests need PostgreSQL, see FERRO_TEST_DATABASE_URL");
        let db = Self { pool, schema };
        db.execute(&format!("CREATE SCHEMA {}", db.schema)).await;
        db
    }

    async fn execute(&self, sql: &str) {
        sqlx::raw_sql(AssertSqlSafe(sql.to_owned()))
            .execute(&self.pool)
            .await
            .unwrap();
    }

    async fn drop(self) {
        self.execute(&format!("DROP SCHEMA {} CASCADE", self.schema))
            .await;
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
        migrator::migrate(&self.pool, &registry).await?;
        Ok(api::router(AppState {
            pool: self.pool.clone(),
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

#[tokio::test]
async fn bundled_articles_work_end_to_end() {
    let db = TestDb::new().await;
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

#[tokio::test]
async fn every_field_type_round_trips() {
    let db = TestDb::new().await;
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

#[tokio::test]
async fn bad_requests_get_json_errors() {
    let db = TestDb::new().await;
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

#[tokio::test]
async fn migrations_are_additive_and_repeatable() {
    let db = TestDb::new().await;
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
    let old: String = sqlx::query_scalar("SELECT old FROM things WHERE id = 1")
        .fetch_one(&db.pool)
        .await
        .unwrap();
    assert_eq!(old, "kept");
    db.drop().await;
}

#[tokio::test]
async fn pending_lists_migrations_without_applying_them() {
    let db = TestDb::new().await;
    let registry = SchemaRegistry::load("schemas".as_ref()).unwrap();
    let mut conn = db.pool.acquire().await.unwrap();

    let pending = migrator::pending(&mut conn, &registry).await.unwrap();
    assert!(
        pending
            .iter()
            .any(|s| s.contains("CREATE TABLE \"articles\""))
    );
    // Nothing was applied, so the answer is the same.
    let again = migrator::pending(&mut conn, &registry).await.unwrap();
    assert_eq!(again, pending);

    migrator::migrate(&db.pool, &registry).await.unwrap();
    let pending = migrator::pending(&mut conn, &registry).await.unwrap();
    assert_eq!(pending, Vec::<String>::new());
    drop(conn);
    db.drop().await;
}

#[tokio::test]
async fn refuses_unsafe_migrations() {
    let db = TestDb::new().await;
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

#[tokio::test]
async fn replicas_can_start_together() {
    let db = TestDb::new().await;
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
