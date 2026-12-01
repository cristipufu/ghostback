//! Executable ownership and stable Homebrew paths, independent of shell config.
use crate::{Result, files, invalid};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Distribution {
    #[default]
    Standalone,
    Homebrew,
}

pub struct Binary {
    pub path: PathBuf,
    pub distribution: Distribution,
}

pub fn installation_binary(source: &Path, home: &Path) -> Result<Binary> {
    let actual = source.canonicalize()?;
    if let Some(path) = homebrew_stable(&actual, "graveyard")? {
        return Ok(Binary {
            path,
            distribution: Distribution::Homebrew,
        });
    }
    Ok(Binary {
        path: home.join(".local/bin/graveyard"),
        distribution: Distribution::Standalone,
    })
}

fn homebrew_stable(actual: &Path, name: &str) -> Result<Option<PathBuf>> {
    let bin = actual.parent();
    let keg = bin.and_then(Path::parent);
    let rack = keg.and_then(Path::parent);
    let cellar = rack.and_then(Path::parent);
    let matches = actual.file_name().is_some_and(|item| item == name)
        && bin
            .and_then(Path::file_name)
            .is_some_and(|item| item == "bin")
        && rack
            .and_then(Path::file_name)
            .is_some_and(|item| item == name)
        && cellar
            .and_then(Path::file_name)
            .is_some_and(|item| item == "Cellar");
    if !matches {
        return Ok(None);
    }
    let prefix = cellar
        .and_then(Path::parent)
        .ok_or_else(|| invalid("invalid Homebrew prefix"))?;
    let path = prefix.join(format!("opt/{name}/bin/{name}"));
    if path.canonicalize().ok().as_deref() != Some(actual) || !files::is_executable(&path) {
        return Err(invalid(format!(
            "Homebrew's stable {name} link is missing or points to another version. Run brew link {name}, then retry setup."
        )));
    }
    Ok(Some(path))
}
