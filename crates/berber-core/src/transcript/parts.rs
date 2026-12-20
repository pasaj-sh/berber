//! Finished chunks are saved as they come, so a cancelled or crashed run continues at the next
//! chunk. `recipe.json` records what the parts were made with; parts made differently are
//! thrown away.

use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use super::Segment;
use super::chunks::Chunk;
use crate::{Error, Result};

const RECIPE: &str = "recipe.json";

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct Recipe {
    pub model_file: String,
    pub chunk_s: f64,
    pub overlap_s: f64,
    pub window_s: f64,
    pub pause_s: f64,
    pub prompts: Vec<String>,
    /// Detected once, before the first chunk, then kept for every chunk.
    pub language: Option<String>,
}

impl Recipe {
    fn makes_the_same_parts_as(&self, other: &Recipe) -> bool {
        self.model_file == other.model_file
            && self.chunk_s == other.chunk_s
            && self.overlap_s == other.overlap_s
            && self.window_s == other.window_s
            && self.pause_s == other.pause_s
            && self.prompts == other.prompts
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct Part {
    start: f64,
    end: f64,
    segments: Vec<Segment>,
}

pub(crate) struct Parts {
    dir: PathBuf,
    recipe: Recipe,
}

impl Parts {
    /// Opens the parts in `dir`, or starts over if they were made differently.
    /// The language comes from the saved recipe when there is one.
    pub fn open(dir: &Path, mut recipe: Recipe) -> Result<Self> {
        let saved: Option<Recipe> = super::read_json(&dir.join(RECIPE)).ok();
        if let Some(saved) = saved.filter(|saved| saved.makes_the_same_parts_as(&recipe)) {
            recipe.language = saved.language;
        } else {
            if dir.exists() {
                fs::remove_dir_all(dir).map_err(Error::io(dir))?;
            }
            crate::paths::create(dir.to_path_buf())?;
            recipe.language = None;
            super::write_json(&dir.join(RECIPE), &recipe)?;
        }
        Ok(Self {
            dir: dir.to_path_buf(),
            recipe,
        })
    }

    pub fn language(&self) -> Option<&str> {
        self.recipe.language.as_deref()
    }

    pub fn set_language(&mut self, language: &str) -> Result<()> {
        self.recipe.language = Some(language.to_string());
        super::write_json(&self.dir.join(RECIPE), &self.recipe)
    }

    fn path(&self, chunk: &Chunk) -> PathBuf {
        self.dir.join(format!("{:04}.json", chunk.index))
    }

    /// The chunk's segments if it was finished before, with the same bounds.
    pub fn get(&self, chunk: &Chunk) -> Option<Vec<Segment>> {
        let part: Part = super::read_json(&self.path(chunk)).ok()?;
        (part.start == chunk.start && part.end == chunk.end).then_some(part.segments)
    }

    pub fn save(&self, chunk: &Chunk, segments: &[Segment]) -> Result<()> {
        let part = Part {
            start: chunk.start,
            end: chunk.end,
            segments: segments.to_vec(),
        };
        super::write_json(&self.path(chunk), &part)
    }

    pub fn remove(self) -> Result<()> {
        fs::remove_dir_all(&self.dir).map_err(Error::io(&self.dir))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::transcript::chunks::split;
    use crate::transcript::word;

    fn recipe_with(model_file: &str) -> Recipe {
        Recipe {
            model_file: model_file.into(),
            chunk_s: 600.0,
            overlap_s: 10.0,
            window_s: 30.0,
            pause_s: 5.0,
            prompts: vec!["Rust".into()],
            language: None,
        }
    }

    #[test]
    fn resumes_with_the_same_recipe_and_starts_over_with_another() {
        let home = tempfile::tempdir().unwrap();
        let dir = home.path().join("transcript.parts");
        let chunks = split(1500.0, 600.0, 10.0);
        let segments = vec![Segment::from_words(vec![word(1.0, 2.0, "selam")], "tr").unwrap()];

        let mut parts = Parts::open(&dir, recipe_with("a.bin")).unwrap();
        assert_eq!(parts.language(), None);
        parts.set_language("tr").unwrap();
        parts.save(&chunks[0], &segments).unwrap();
        assert_eq!(parts.get(&chunks[0]), Some(segments.clone()));
        assert_eq!(parts.get(&chunks[1]), None);

        let parts = Parts::open(&dir, recipe_with("a.bin")).unwrap();
        assert_eq!(parts.language(), Some("tr"));
        assert_eq!(parts.get(&chunks[0]), Some(segments.clone()));

        let other_bounds = split(1500.0, 300.0, 10.0);
        assert_eq!(parts.get(&other_bounds[0]), None);

        let parts = Parts::open(&dir, recipe_with("b.bin")).unwrap();
        assert_eq!(parts.language(), None);
        assert_eq!(parts.get(&chunks[0]), None);
        parts.remove().unwrap();
        assert!(!dir.exists());
    }

    #[test]
    fn other_prompts_or_an_older_recipe_start_over() {
        let home = tempfile::tempdir().unwrap();
        let dir = home.path().join("parts");
        let chunks = split(100.0, 600.0, 10.0);
        let segments = vec![Segment::from_words(vec![word(1.0, 2.0, "selam")], "tr").unwrap()];
        Parts::open(&dir, recipe_with("a.bin"))
            .unwrap()
            .save(&chunks[0], &segments)
            .unwrap();

        let reworded = Recipe {
            prompts: vec!["Rust, somestreamer.".into()],
            ..recipe_with("a.bin")
        };
        let parts = Parts::open(&dir, reworded.clone()).unwrap();
        assert_eq!(parts.get(&chunks[0]), None);
        parts.save(&chunks[0], &segments).unwrap();

        fs::write(
            dir.join(RECIPE),
            r#"{"model_file":"a.bin","chunk_s":600.0,"overlap_s":10.0,"prompt":"Rust","language":"tr"}"#,
        )
        .unwrap();
        assert_eq!(Parts::open(&dir, reworded).unwrap().get(&chunks[0]), None);
    }

    #[test]
    fn a_broken_part_is_redone() {
        let home = tempfile::tempdir().unwrap();
        let dir = home.path().join("parts");
        let chunks = split(100.0, 600.0, 10.0);
        let parts = Parts::open(&dir, recipe_with("a.bin")).unwrap();
        fs::write(dir.join("0000.json"), "{\"start\":0,").unwrap();
        assert_eq!(parts.get(&chunks[0]), None);
    }
}
