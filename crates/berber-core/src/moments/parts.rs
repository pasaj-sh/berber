//! Answers already paid for, one file each, so a cancelled or failed run picks up where it
//! stopped. `recipe.json` records what they were asked with: another profile, prompt or model
//! throws them all away.

use std::fs;
use std::path::{Path, PathBuf};

use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::transcript::{read_json, write_json};
use crate::{Error, Result};

const RECIPE: &str = "recipe.json";

pub(crate) struct Parts {
    dir: PathBuf,
}

impl Parts {
    pub fn open(dir: &Path, recipe: &impl Serialize) -> Result<Self> {
        let recipe = serde_json::to_value(recipe).expect("plain data serializes");
        let saved: Option<Value> = read_json(&dir.join(RECIPE)).ok();
        if saved.as_ref() != Some(&recipe) {
            if dir.exists() {
                fs::remove_dir_all(dir).map_err(Error::io(dir))?;
            }
            crate::paths::create(dir.to_path_buf())?;
            write_json(&dir.join(RECIPE), &recipe)?;
        }
        Ok(Self {
            dir: dir.to_path_buf(),
        })
    }

    fn path(&self, key: &str) -> PathBuf {
        self.dir.join(format!("{key}.json"))
    }

    pub fn get<T: DeserializeOwned>(&self, key: &str) -> Option<T> {
        read_json(&self.path(key)).ok()
    }

    pub fn save<T: Serialize>(&self, key: &str, value: &T) -> Result<()> {
        write_json(&self.path(key), value)
    }
}

/// A short fingerprint of everything that shapes an answer, for a recipe.
pub(crate) fn fingerprint(parts: &[&str]) -> String {
    let mut hash = Sha256::new();
    for part in parts {
        hash.update(part.as_bytes());
        hash.update([0]);
    }
    hash.finalize()
        .iter()
        .take(8)
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Serialize)]
    struct Recipe<'a> {
        model: &'a str,
        prompts: String,
    }

    #[test]
    fn keeps_parts_for_the_same_recipe_only() {
        let home = tempfile::tempdir().unwrap();
        let dir = home.path().join("moments.parts");
        let recipe = |model, prompt| Recipe {
            model,
            prompts: fingerprint(&[prompt, "schema"]),
        };

        let parts = Parts::open(&dir, &recipe("claude-haiku-5-5", "find v1")).unwrap();
        parts.save("0000", &vec![1, 2, 3]).unwrap();
        assert_eq!(parts.get::<Vec<i32>>("0000"), Some(vec![1, 2, 3]));
        assert_eq!(parts.get::<Vec<i32>>("0001"), None);

        let parts = Parts::open(&dir, &recipe("claude-haiku-5-5", "find v1")).unwrap();
        assert_eq!(parts.get::<Vec<i32>>("0000"), Some(vec![1, 2, 3]));

        let parts = Parts::open(&dir, &recipe("claude-haiku-5-5", "find v2")).unwrap();
        assert_eq!(parts.get::<Vec<i32>>("0000"), None, "another prompt");
        parts.save("0000", &vec![4]).unwrap();

        let parts = Parts::open(&dir, &recipe("claude-sonnet-5-5", "find v2")).unwrap();
        assert_eq!(parts.get::<Vec<i32>>("0000"), None, "another model");

        fs::write(dir.join("0000.json"), "[1,").unwrap();
        assert_eq!(
            parts.get::<Vec<i32>>("0000"),
            None,
            "a broken part is redone"
        );
    }

    #[test]
    fn fingerprints() {
        assert_eq!(fingerprint(&["a", "b"]), fingerprint(&["a", "b"]));
        assert_ne!(fingerprint(&["a", "b"]), fingerprint(&["ab"]));
        assert_eq!(fingerprint(&["a"]).len(), 16);
    }
}
