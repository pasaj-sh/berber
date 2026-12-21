//! Turning a short's edit into a vertical video.

pub mod ass;
pub mod captions;
pub mod compose;
pub mod edit;
pub mod encoder;
pub mod export;
pub mod fonts;
pub mod graph;
pub mod images;
pub mod levels;
pub mod session;

use std::fs;
use std::path::{Component, Path, PathBuf};

use serde::{Deserialize, Serialize};

pub use edit::Edit;

use crate::moments::parts::fingerprint;
use crate::transcript::{read_json, write_json};
use crate::{Error, Result};

/// Bumped when the same edit renders differently, so every short is made again.
pub const RENDERER_VERSION: u32 = 1;

/// What was rendered last, kept next to the short as `rendered.json`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Rendered {
    /// [`key`] of what it was made from.
    pub key: String,
    pub encoder: String,
    /// How long rendering took.
    pub seconds: f64,
    pub size: u64,
    pub rendered_at: String,
}

impl Rendered {
    pub fn read(path: &Path) -> Option<Self> {
        read_json(path).ok()
    }

    pub fn write(&self, path: &Path) -> Result<()> {
        write_json(path, self)
    }
}

pub(crate) fn stamp(path: &Path) -> String {
    match fs::metadata(path) {
        Ok(meta) => {
            let modified = meta
                .modified()
                .ok()
                .and_then(|at| at.duration_since(std::time::UNIX_EPOCH).ok())
                .map_or(0, |at| at.as_nanos());
            format!("{}:{modified}", meta.len())
        }
        Err(_) => "missing".into(),
    }
}

/// Changes whenever the render would: the edit file, the files it uses, or the renderer.
pub fn key(edit_json: &[u8], edit: &Edit) -> String {
    let logo = edit.logo.as_ref().map(|logo| stamp(&logo.path));
    fingerprint(&[
        &RENDERER_VERSION.to_string(),
        &String::from_utf8_lossy(edit_json),
        &stamp(&edit.source),
        logo.as_deref().unwrap_or(""),
    ])
}

/// Whether `video` is missing or was made from something other than `key`.
pub fn needs_render(video: &Path, rendered: &Path, key: &str) -> bool {
    !video.is_file() || Rendered::read(rendered).is_none_or(|r| r.key != key)
}

/// `to` as seen from `from`, both absolute, when they share a root; `None` across drives.
pub fn relative(from: &Path, to: &Path) -> Option<PathBuf> {
    let from: Vec<Component> = from.components().collect();
    let to: Vec<Component> = to.components().collect();
    if from.first() != to.first() {
        return None;
    }
    let common = from.iter().zip(&to).take_while(|(a, b)| a == b).count();
    let mut path: PathBuf =
        std::iter::repeat_n(Component::ParentDir, from.len() - common).collect();
    path.extend(&to[common..]);
    Some(path)
}

/// A path as an ffmpeg filter option value inside a filter graph.
pub fn filter_path(path: &Path) -> String {
    let text = path.to_string_lossy().replace('\\', "/");
    let escape = |text: &str, special: &[char]| {
        let mut out = String::new();
        for c in text.chars() {
            if special.contains(&c) {
                out.push('\\');
            }
            out.push(c);
        }
        out
    };
    let option = escape(&text, &['\\', '\'', ':']);
    escape(&option, &['\\', '\'', '[', ']', ',', ';'])
}

/// What the render writes besides the video, next to the edit.
pub fn write_overlays(
    edit: &Edit,
    composition: &compose::Composition,
    dir: &Path,
) -> Result<graph::Overlays> {
    let write = |name: &str, data: &[u8]| {
        let path = dir.join(name);
        fs::write(&path, data).map_err(Error::io(&path))
    };
    write(
        graph::ASS_FILE,
        ass::subtitles(edit, composition)?.as_bytes(),
    )?;
    let bubble = match &edit.chat {
        Some(chat) => {
            let png = images::bubble(chat, edit.censor)?;
            write(graph::BUBBLE_FILE, &png.data)?;
            Some((png.width, png.height))
        }
        None => None,
    };
    if composition.round.is_some() {
        write(
            graph::MASK_FILE,
            &images::round_mask(compose::ROUND_CAM)?.data,
        )?;
        let rim = compose::ROUND_CAM + 2 * compose::ROUND_RING;
        write(graph::RIM_FILE, &images::rim(rim)?.data)?;
    }
    let logo = match &edit.logo {
        Some(logo) if logo.path.is_file() => Some(logo.path.clone()),
        Some(logo) => return Err(Error::io(&logo.path)(std::io::ErrorKind::NotFound.into())),
        None => None,
    };
    Ok(graph::Overlays { bubble, logo })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::framing::Layout;
    use crate::render::edit::Seen;
    use crate::render::edit::tests::{framing, overlay, segments, short};
    use crate::settings::Settings;

    #[test]
    fn renders_again_only_when_something_changed() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("vod.mp4");
        fs::write(&source, b"video").unwrap();
        let edit = edit::generate(
            &short(vec![(1.0, 2.0)]),
            &source,
            &framing(Layout::FaceScreen, Some(overlay())),
            &Seen::default(),
            &segments(),
            &Settings::default(),
        );
        let json = serde_json::to_vec(&edit).unwrap();
        let first = key(&json, &edit);
        assert_eq!(first.len(), 16);
        assert_eq!(key(&json, &edit), first);

        let mut changed = edit.clone();
        changed.censor = false;
        let other = serde_json::to_vec(&changed).unwrap();
        assert_ne!(key(&other, &changed), first);

        fs::write(&source, b"another video").unwrap();
        let second = key(&json, &edit);
        assert_ne!(second, first, "the source changed");

        let video = dir.path().join("short.mp4");
        let rendered = dir.path().join("rendered.json");
        assert!(needs_render(&video, &rendered, &second));
        fs::write(&video, b"mp4").unwrap();
        assert!(needs_render(&video, &rendered, &second));
        Rendered {
            key: second.clone(),
            encoder: "libx264".into(),
            seconds: 1.0,
            size: 3,
            rendered_at: "2026-12-20T10:00:00Z".into(),
        }
        .write(&rendered)
        .unwrap();
        assert!(!needs_render(&video, &rendered, &second));
        assert!(needs_render(&video, &rendered, &first));
        fs::remove_file(&video).unwrap();
        assert!(needs_render(&video, &rendered, &second));
    }

    #[test]
    fn paths_for_filters() {
        assert_eq!(
            relative(
                Path::new("/data/streams/1/shorts/2"),
                Path::new("/data/fonts")
            ),
            Some(PathBuf::from("../../../../fonts"))
        );
        assert_eq!(
            relative(Path::new("/a/b"), Path::new("/a/b/c")),
            Some(PathBuf::from("c"))
        );
        assert_eq!(filter_path(Path::new("../../fonts")), "../../fonts");
        assert_eq!(
            filter_path(Path::new("C:\\Users\\me\\it's [x]")),
            "C\\\\:/Users/me/it\\\\\\'s \\[x\\]"
        );
    }

    #[test]
    fn overlays_are_written_next_to_the_edit() {
        let dir = tempfile::tempdir().unwrap();
        let mut edit = edit::generate(
            &short(vec![(1.0, 2.0)]),
            Path::new("/videos/vod.mp4"),
            &framing(Layout::FaceScreen, Some(overlay())),
            &Seen::default(),
            &segments(),
            &Settings::default(),
        );
        edit.layout = Layout::Game;
        let composition = compose::compose(&edit, 1920, 1080);
        let overlays = write_overlays(&edit, &composition, dir.path()).unwrap();
        assert_eq!(overlays.bubble.map(|(w, _)| w), Some(960));
        for name in [
            graph::ASS_FILE,
            graph::BUBBLE_FILE,
            graph::MASK_FILE,
            graph::RIM_FILE,
        ] {
            assert!(dir.path().join(name).is_file(), "{name}");
        }
        edit.logo = Some(edit::Logo {
            path: dir.path().join("missing.png"),
            corner: edit::Corner::TopLeft,
        });
        assert!(write_overlays(&edit, &composition, dir.path()).is_err());
    }
}
