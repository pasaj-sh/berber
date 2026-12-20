use std::fs;
use std::path::{Path, PathBuf};

use directories::ProjectDirs;

use crate::{Error, Result};

#[derive(Debug, Clone)]
pub struct Paths {
    data_dir: PathBuf,
    config_dir: PathBuf,
}

impl Paths {
    pub fn from_env() -> Result<Self> {
        match std::env::var_os("BERBER_HOME") {
            Some(home) if !home.is_empty() => Ok(Self::portable(home)),
            _ => Self::system(),
        }
    }

    pub fn system() -> Result<Self> {
        let dirs = ProjectDirs::from("sh", "pasaj", "berber").ok_or(Error::NoHome)?;
        Ok(Self {
            data_dir: dirs.data_dir().to_path_buf(),
            config_dir: dirs.config_dir().to_path_buf(),
        })
    }

    pub fn portable(home: impl AsRef<Path>) -> Self {
        let home = home.as_ref();
        Self {
            data_dir: home.join("data"),
            config_dir: home.join("config"),
        }
    }

    pub fn data_dir(&self) -> &Path {
        &self.data_dir
    }

    pub fn config_dir(&self) -> &Path {
        &self.config_dir
    }

    pub fn db_path(&self) -> PathBuf {
        self.data_dir.join("berber.db")
    }

    pub fn config_path(&self) -> PathBuf {
        self.config_dir.join("config.toml")
    }

    pub fn stream_dir(&self, stream_id: i64) -> Result<PathBuf> {
        create(self.stream_dir_path(stream_id))
    }

    pub fn stream_dir_path(&self, stream_id: i64) -> PathBuf {
        self.data_dir.join("streams").join(stream_id.to_string())
    }

    pub fn models_dir(&self) -> Result<PathBuf> {
        create(self.data_dir.join("models"))
    }

    pub fn tools_dir(&self) -> Result<PathBuf> {
        create(self.data_dir.join("tools"))
    }
}

pub(crate) fn create(dir: PathBuf) -> Result<PathBuf> {
    fs::create_dir_all(&dir).map_err(Error::io(&dir))?;
    Ok(dir)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn portable_layout() {
        let home = tempfile::tempdir().unwrap();
        let paths = Paths::portable(home.path());
        assert_eq!(paths.db_path(), home.path().join("data/berber.db"));
        assert_eq!(paths.config_path(), home.path().join("config/config.toml"));
        assert!(!paths.data_dir().exists());

        let stream = paths.stream_dir(7).unwrap();
        assert_eq!(stream, home.path().join("data/streams/7"));
        assert!(stream.is_dir());
        assert!(paths.models_dir().unwrap().is_dir());
        assert!(paths.tools_dir().unwrap().is_dir());
    }
}
