//! Runs the compiled `ferro` binary. No database server needed.

use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Output},
};

use uuid::Uuid;

fn temp_dir() -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(Uuid::new_v4().to_string());
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn ferro(dir: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_ferro"))
        .args(args)
        .current_dir(dir)
        .env_remove("DATABASE_URL")
        .env_remove("FERRO_SCHEMAS_DIR")
        .output()
        .unwrap()
}

#[test]
fn new_creates_a_valid_project_and_never_overwrites() {
    let dir = temp_dir();
    let output = ferro(&dir, &["new", "blog"]);
    assert!(output.status.success(), "{output:?}");
    let project = dir.join("blog");
    assert_eq!(
        fs::read_to_string(project.join(".gitignore")).unwrap(),
        ".env\n*.db\n*.db-shm\n*.db-wal\n"
    );

    let output = ferro(&project, &["check"]);
    assert!(output.status.success(), "{output:?}");
    assert!(output.stderr.is_empty(), "{output:?}");

    fs::write(project.join(".env"), "MINE=1\n").unwrap();
    let output = ferro(&dir, &["new", "blog"]);
    assert!(!output.status.success());
    assert_eq!(
        fs::read_to_string(project.join(".env")).unwrap(),
        "MINE=1\n"
    );
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn check_reports_every_broken_file() {
    let dir = temp_dir();
    fs::create_dir(dir.join("schemas")).unwrap();
    for name in ["a.json", "b.json"] {
        fs::write(dir.join("schemas").join(name), "{}").unwrap();
    }
    let output = ferro(&dir, &["check"]);
    assert!(!output.status.success());
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(
        stderr.contains("a.json") && stderr.contains("b.json"),
        "{stderr}"
    );
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn new_projects_use_sqlite_without_any_setup() {
    let dir = temp_dir();
    assert!(ferro(&dir, &["new", "blog"]).status.success());
    let project = dir.join("blog");

    // A dry run leaves no file behind.
    let dry_run = ferro(&project, &["migrate", "--dry-run"]);
    assert!(dry_run.status.success(), "{dry_run:?}");
    let sql = String::from_utf8(dry_run.stdout).unwrap();
    assert!(sql.contains("CREATE TABLE \"articles\""), "{sql}");
    assert!(!project.join("ferro.db").exists());

    let output = ferro(&project, &["migrate"]);
    assert!(output.status.success(), "{output:?}");
    assert!(project.join("ferro.db").exists());
    let dry_run = ferro(&project, &["migrate", "--dry-run"]);
    assert!(dry_run.status.success(), "{dry_run:?}");
    assert!(dry_run.stdout.is_empty(), "{dry_run:?}");
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn an_unreachable_postgres_is_an_error_not_a_fallback() {
    let dir = temp_dir();
    assert!(ferro(&dir, &["new", "blog"]).status.success());
    let project = dir.join("blog");
    let url = "postgres://localhost:1/none";
    let output = ferro(&project, &["migrate", "--database-url", url]);
    assert!(!output.status.success());
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(
        stderr.contains("could not connect to PostgreSQL"),
        "{stderr}"
    );
    assert!(!project.join("ferro.db").exists());
    fs::remove_dir_all(dir).unwrap();
}
