//! Creates new projects for `ferro new`.

use std::{fs, path::Path};

use anyhow::{Context, Result, ensure};

const ENV: &str = include_str!("../templates/env");

const FILES: [(&str, &str); 6] = [
    (
        "schemas/article.json",
        include_str!("../templates/schemas/article.json"),
    ),
    (".env", ENV),
    (".env.example", ENV),
    (".gitignore", include_str!("../templates/gitignore")),
    (
        "docker-compose.yml",
        include_str!("../templates/docker-compose.yml"),
    ),
    ("README.md", include_str!("../templates/README.md")),
];

/// Writes the starter files into `dir`, which must be missing or empty.
pub fn create(dir: &Path) -> Result<()> {
    fs::create_dir_all(dir).with_context(|| format!("could not create {}", dir.display()))?;
    let is_empty = fs::read_dir(dir)
        .with_context(|| format!("could not read {}", dir.display()))?
        .next()
        .is_none();
    ensure!(is_empty, "{} is not empty", dir.display());

    fs::create_dir(dir.join("schemas"))?;
    for (name, contents) in FILES {
        let path = dir.join(name);
        fs::write(&path, contents)
            .with_context(|| format!("could not write {}", path.display()))?;
    }
    Ok(())
}
