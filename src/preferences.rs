use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
};

use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Language {
    #[default]
    Chinese,
    English,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Theme {
    #[default]
    System,
    Light,
    Dark,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(default)]
pub struct Preferences {
    pub root: Option<PathBuf>,
    pub codex_binary: Option<PathBuf>,
    pub language: Language,
    pub theme: Theme,
}

impl Preferences {
    pub fn default_root(&self) -> Option<PathBuf> {
        self.root
            .clone()
            .or_else(|| {
                std::env::var_os("CODEX_HOME")
                    .filter(|path| !path.is_empty())
                    .map(PathBuf::from)
            })
            .or_else(|| dirs::home_dir().map(|home| home.join(".codex")))
    }

    pub fn load() -> Self {
        preferences_path()
            .and_then(|path| fs::read(path).ok())
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default()
    }

    pub fn save(&self, source_root: Option<&Path>) -> anyhow::Result<()> {
        let path = preferences_path()
            .ok_or_else(|| anyhow::anyhow!("App config directory is unavailable"))?;
        let directory = path.parent().expect("config path has a parent");
        if let Some(source_root) = source_root {
            // XDG_CONFIG_HOME can be manually pointed into the session store.
            // Check the nearest existing parent before creating anything there.
            if let Some(existing) = directory.ancestors().find(|path| path.exists()) {
                let resolved = existing
                    .canonicalize()?
                    .join(directory.strip_prefix(existing)?);
                if resolved.starts_with(source_root) {
                    anyhow::bail!("App configuration directory is inside the session store");
                }
            }
        }
        fs::create_dir_all(directory)?;
        let mut temporary = tempfile::NamedTempFile::new_in(directory)?;
        serde_json::to_writer_pretty(&mut temporary, self)?;
        temporary.write_all(b"\n")?;
        temporary.flush()?;
        temporary.persist(path).map_err(|err| err.error)?;
        Ok(())
    }
}

fn preferences_path() -> Option<PathBuf> {
    dirs::config_dir().map(|directory| {
        directory
            .join("codex-session-manager")
            .join("settings.json")
    })
}
