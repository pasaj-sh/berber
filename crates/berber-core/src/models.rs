//! The models berber runs locally: which whisper.cpp model file each `whisper_model` setting
//! uses, the face detector that finds the streamer's camera, and downloading them from
//! Hugging Face into the models dir.

use std::path::{Path, PathBuf};

use serde::Deserialize;

use crate::settings::WhisperModel;
use crate::tools::Progress;
use crate::tools::download::{self, Client};
use crate::{Error, Paths, Result};

const HUGGING_FACE: &str = "https://huggingface.co";

/// A model file at a fixed commit of its Hugging Face repo, so its contents cannot change
/// under us; the SHA-256 to check it against is pinned here, or else comes from the repo's
/// file listing.
#[derive(Debug, PartialEq, Eq)]
pub struct ModelFile {
    pub name: &'static str,
    pub size: u64,
    repo: &'static str,
    revision: &'static str,
    sha256: Option<&'static str>,
    pub(crate) alignment: Option<Alignment>,
}

/// Which of the model's attention heads line words up with the audio; whisper.cpp knows
/// them for the original models.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Alignment {
    Small,
    LargeV3,
    LargeV3Turbo,
}

const WHISPER_REPO: &str = "ggerganov/whisper.cpp";
const WHISPER_REVISION: &str = "5359861c739e955e79d9a303bcbc70fb988958b1";

const FAST: ModelFile = ModelFile {
    name: "ggml-small-q8_0.bin",
    size: 264_464_607,
    repo: WHISPER_REPO,
    revision: WHISPER_REVISION,
    sha256: None,
    alignment: Some(Alignment::Small),
};

const BALANCED: ModelFile = ModelFile {
    name: "ggml-large-v3-turbo-q8_0.bin",
    size: 874_188_075,
    repo: WHISPER_REPO,
    revision: WHISPER_REVISION,
    sha256: None,
    alignment: Some(Alignment::LargeV3Turbo),
};

const BEST: ModelFile = ModelFile {
    name: "ggml-large-v3-q5_0.bin",
    size: 1_081_140_203,
    repo: WHISPER_REPO,
    revision: WHISPER_REVISION,
    sha256: None,
    alignment: Some(Alignment::LargeV3),
};

/// Silero voice activity detection, used with every model to skip silence and music.
pub const VAD: ModelFile = ModelFile {
    name: "ggml-silero-v5.1.2.bin",
    size: 885_098,
    repo: "ggml-org/whisper-vad",
    revision: "9ffd54a1e1ee413ddf265af9913beaf518d1639b",
    sha256: None,
    alignment: None,
};

/// YuNet from the OpenCV model zoo (MIT), which tells the streamer's camera from the rest of
/// the picture.
pub const FACES: ModelFile = ModelFile {
    name: "face_detection_yunet_2023mar.onnx",
    size: 232_589,
    repo: "opencv/face_detection_yunet",
    revision: "3cc26e7f1014a5ee5d74a42acee58bafc9d0a310",
    sha256: Some("8f2383e4dd3cfbb4553ea8718107fc0423210dc964f9f4280604804ed2552fa4"),
    alignment: None,
};

pub fn file(model: WhisperModel) -> &'static ModelFile {
    match model {
        WhisperModel::Fast => &FAST,
        WhisperModel::Balanced => &BALANCED,
        WhisperModel::Best => &BEST,
    }
}

impl ModelFile {
    fn url(&self) -> String {
        format!(
            "{HUGGING_FACE}/{}/resolve/{}/{}",
            self.repo, self.revision, self.name
        )
    }

    fn listing_url(&self) -> String {
        format!(
            "{HUGGING_FACE}/api/models/{}/tree/{}",
            self.repo, self.revision
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelStatus {
    pub model: WhisperModel,
    pub file: &'static ModelFile,
    pub installed: bool,
}

pub struct Models {
    dir: PathBuf,
}

impl Models {
    pub fn new(paths: &Paths) -> Result<Self> {
        Ok(Self::with(paths.models_dir()?))
    }

    pub fn with(dir: PathBuf) -> Self {
        Self { dir }
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    pub fn path(&self, file: &ModelFile) -> PathBuf {
        self.dir.join(file.name)
    }

    /// Files are checked when downloaded and only then moved into place, so the right size
    /// means the right file.
    pub fn is_installed(&self, file: &ModelFile) -> bool {
        std::fs::metadata(self.path(file)).is_ok_and(|meta| meta.len() == file.size)
    }

    pub fn status(&self) -> Vec<ModelStatus> {
        [
            WhisperModel::Fast,
            WhisperModel::Balanced,
            WhisperModel::Best,
        ]
        .into_iter()
        .map(|model| ModelStatus {
            model,
            file: file(model),
            installed: self.is_installed(file(model)) && self.is_installed(&VAD),
        })
        .collect()
    }

    /// Downloads the model and the voice activity model, whichever is not installed yet.
    /// Returns false if both already were.
    pub fn install(&self, model: WhisperModel, progress: &mut dyn Progress) -> Result<bool> {
        let missing: Vec<&ModelFile> = [&VAD, file(model)]
            .into_iter()
            .filter(|file| !self.is_installed(file))
            .collect();
        if missing.is_empty() {
            return Ok(false);
        }
        let client = Client::new();
        for file in missing {
            self.download(&client, file, progress)?;
        }
        Ok(true)
    }

    /// The face detector, downloaded first if it is not installed yet.
    pub fn faces(&self, progress: &mut dyn Progress) -> Result<PathBuf> {
        if !self.is_installed(&FACES) {
            self.download(&Client::new(), &FACES, progress)?;
        }
        Ok(self.path(&FACES))
    }

    fn download(
        &self,
        client: &Client,
        file: &ModelFile,
        progress: &mut dyn Progress,
    ) -> Result<()> {
        let sha256 = match file.sha256 {
            Some(sha256) => sha256.to_string(),
            None => {
                let listing: Vec<ListedFile> = client.json(&file.listing_url())?;
                listed_sha256(&listing, file.name).ok_or_else(|| Error::ChecksumMissing {
                    file: file.name.to_string(),
                    list: format!("the {} file listing", file.repo),
                })?
            }
        };
        let download = client.download(
            &file.url(),
            file.name,
            &self.dir,
            &sha256,
            file.size,
            progress,
        )?;
        download::install_file(download, &self.path(file))
    }

    /// Paths to the model and the voice activity model, or an error saying how to get them.
    pub fn require(&self, model: WhisperModel) -> Result<(PathBuf, PathBuf)> {
        let model_file = file(model);
        if !self.is_installed(model_file) || !self.is_installed(&VAD) {
            return Err(Error::ModelMissing(model));
        }
        Ok((self.path(model_file), self.path(&VAD)))
    }
}

/// One entry of Hugging Face's `api/models/<repo>/tree/<revision>` listing.
#[derive(Debug, Deserialize)]
struct ListedFile {
    path: String,
    lfs: Option<Lfs>,
}

#[derive(Debug, Deserialize)]
struct Lfs {
    /// The SHA-256 of the file's contents.
    oid: String,
}

fn listed_sha256(listing: &[ListedFile], name: &str) -> Option<String> {
    let oid = &listing.iter().find(|f| f.path == name)?.lfs.as_ref()?.oid;
    let valid = oid.len() == 64 && oid.bytes().all(|b| b.is_ascii_hexdigit());
    valid.then(|| oid.to_ascii_lowercase())
}

#[cfg(test)]
mod tests {
    use super::*;

    const LISTING: &str = r#"[
        {"type":"file","oid":"c7d9f3332a950355d5a77d85000f05e6f45435ea","size":1477,"path":".gitattributes"},
        {"type":"file","oid":"0e2474d5ec0361bb1726829aa83317ed4cbc3f18","size":574041195,
         "lfs":{"oid":"394221709cd5ad1f40c46e6031ca61bce88931e6e088c188294c6d5a55ffa7e2","size":574041195,"pointerSize":134},
         "xetHash":"x","path":"ggml-large-v3-turbo-q5_0.bin"},
        {"type":"file","oid":"dd827281ffb9642e91f152f2a90de53907d4603a","size":874188075,
         "lfs":{"oid":"317EB69C11673C9DE1E1F0D459B253999804EC71AC4C23C17ECF5FBE24E259A1","size":874188075,"pointerSize":134},
         "path":"ggml-large-v3-turbo-q8_0.bin"},
        {"type":"file","oid":"1","size":10,"lfs":{"oid":"not-a-sha","size":10},"path":"broken.bin"}
    ]"#;

    #[test]
    fn checksums_come_from_the_listing() {
        let listing: Vec<ListedFile> = serde_json::from_str(LISTING).unwrap();
        assert_eq!(
            listed_sha256(&listing, "ggml-large-v3-turbo-q5_0.bin").as_deref(),
            Some("394221709cd5ad1f40c46e6031ca61bce88931e6e088c188294c6d5a55ffa7e2")
        );
        assert_eq!(
            listed_sha256(&listing, BALANCED.name).as_deref(),
            Some("317eb69c11673c9de1e1f0d459b253999804ec71ac4c23c17ecf5fbe24e259a1")
        );
        assert_eq!(
            listed_sha256(&listing, ".gitattributes"),
            None,
            "not in LFS"
        );
        assert_eq!(listed_sha256(&listing, "broken.bin"), None);
        assert_eq!(listed_sha256(&listing, "ggml-tiny.bin"), None);
    }

    #[test]
    fn catalog() {
        assert_eq!(file(WhisperModel::Balanced), &BALANCED);
        assert_eq!(
            BALANCED.url(),
            "https://huggingface.co/ggerganov/whisper.cpp/resolve/\
             5359861c739e955e79d9a303bcbc70fb988958b1/ggml-large-v3-turbo-q8_0.bin"
        );
        assert_eq!(
            VAD.listing_url(),
            "https://huggingface.co/api/models/ggml-org/whisper-vad/tree/\
             9ffd54a1e1ee413ddf265af9913beaf518d1639b"
        );
        assert_eq!(
            FACES.url(),
            "https://huggingface.co/opencv/face_detection_yunet/resolve/\
             3cc26e7f1014a5ee5d74a42acee58bafc9d0a310/face_detection_yunet_2023mar.onnx"
        );
        assert!(FACES.sha256.is_some_and(|sha| sha.len() == 64));
        let names: Vec<&str> = [FAST, BALANCED, BEST, VAD].iter().map(|f| f.name).collect();
        assert!(
            names
                .iter()
                .all(|n| n.starts_with("ggml-") && n.ends_with(".bin"))
        );
    }

    #[test]
    fn installed_means_the_right_size() {
        let dir = tempfile::tempdir().unwrap();
        let models = Models::with(dir.path().to_path_buf());
        assert!(matches!(
            models.require(WhisperModel::Fast),
            Err(Error::ModelMissing(WhisperModel::Fast))
        ));
        assert!(models.status().iter().all(|s| !s.installed));

        let vad = std::fs::File::create(models.path(&VAD)).unwrap();
        vad.set_len(VAD.size).unwrap();
        let fast = std::fs::File::create(models.path(&FAST)).unwrap();
        fast.set_len(FAST.size - 1).unwrap();
        assert!(models.require(WhisperModel::Fast).is_err());
        fast.set_len(FAST.size).unwrap();
        let (model, vad) = models.require(WhisperModel::Fast).unwrap();
        assert_eq!(model, dir.path().join("ggml-small-q8_0.bin"));
        assert_eq!(vad, dir.path().join("ggml-silero-v5.1.2.bin"));
        let installed: Vec<bool> = models.status().iter().map(|s| s.installed).collect();
        assert_eq!(installed, [true, false, false]);
        assert!(
            !models
                .install(WhisperModel::Fast, &mut |_: &str, _, _| {})
                .unwrap()
        );
    }
}
