//! Runs the compiled `ferro` binary. No database needed.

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
        ".env\n"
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
