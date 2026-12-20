use std::fs;
use std::path::PathBuf;

use super::Pipeline;
use crate::store::{Stream, StreamStatus};
use crate::{Error, Paths, Result, Source, Store};

impl Pipeline {
    /// Puts `stage`, and with `later` every stage after it, back to pending and throws away
    /// what they keep between runs, so the next run does them again from scratch. Shorts and
    /// the user's decisions on them stay; the next run updates them as any run does. The
    /// downloaded video goes only when `stage` itself is `video`. Returns the stages reset.
    pub fn reset(
        &self,
        store: &Store,
        paths: &Paths,
        stream_id: i64,
        stage: &str,
        later: bool,
    ) -> Result<Vec<&'static str>> {
        let stream = store
            .stream(stream_id)?
            .ok_or(Error::StreamNotFound(stream_id))?;
        if stream.status == StreamStatus::Running {
            return Err(Error::StreamRunning(stream_id));
        }
        let names = self.stage_names();
        let Some(at) = names.iter().position(|name| *name == stage) else {
            return Err(Error::UnknownStage {
                stage: stage.to_string(),
                known: names.join(", "),
            });
        };
        let reset: Vec<&'static str> = if later {
            names[at..].to_vec()
        } else {
            vec![names[at]]
        };
        store.ensure_jobs(stream_id, &names)?;
        for name in &reset {
            for path in kept(store, paths, &stream, name, *name == stage)? {
                remove(&path)?;
            }
            store.reset_job(stream_id, name)?;
        }
        store.set_stream_status(stream_id, StreamStatus::Queued, None)?;
        Ok(reset)
    }
}

/// What `stage` keeps between runs, that would stop it from doing its work again.
fn kept(
    store: &Store,
    paths: &Paths,
    stream: &Stream,
    stage: &str,
    named: bool,
) -> Result<Vec<PathBuf>> {
    let id = stream.id;
    Ok(match stage {
        "video" if named && matches!(stream.source, Source::Twitch { .. }) => {
            vec![paths.video_path(stream)]
        }
        "chat" => vec![paths.chat_path(id)],
        "audio" => vec![paths.audio_path(id)],
        "transcript" => vec![
            paths.transcript_path(id),
            paths.transcript_meta_path(id),
            paths.transcript_parts_dir(id),
        ],
        "signals" => vec![paths.signals_path(id)],
        "moments" => vec![paths.moments_path(id), paths.moments_parts_dir(id)],
        "shorts" => vec![paths.shorts_parts_dir(id)],
        "framing" => vec![paths.framing_path(id)],
        "layout" => vec![paths.layout_parts_dir(id)],
        "render" => store
            .shorts(id)?
            .iter()
            .map(|short| paths.rendered_path(id, short.position))
            .collect(),
        _ => Vec::new(),
    })
}

fn remove(path: &PathBuf) -> Result<()> {
    let removed = if path.is_dir() {
        fs::remove_dir_all(path)
    } else {
        fs::remove_file(path)
    };
    match removed {
        Err(err) if err.kind() != std::io::ErrorKind::NotFound => Err(Error::io(path)(err)),
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::{JobStatus, NewShort, ShortStatus};

    struct Setup {
        _home: tempfile::TempDir,
        paths: Paths,
        store: Store,
        stream: Stream,
    }

    /// A finished stream with every stage's files in place.
    fn setup(source: Source) -> Setup {
        let home = tempfile::tempdir().unwrap();
        let paths = Paths::portable(home.path());
        let store = Store::open_in_memory().unwrap();
        let stream = store.add_stream(&source).unwrap().stream;
        let id = stream.id;
        let names = Pipeline::standard().stage_names();
        store.ensure_jobs(id, &names).unwrap();
        for name in &names {
            store
                .set_job_status(id, name, JobStatus::Done, None)
                .unwrap();
        }
        store
            .set_stream_status(id, StreamStatus::Done, None)
            .unwrap();
        let short = |start: f64| NewShort {
            ranges: vec![(start, start + 40.0)],
            score: 8.0,
            title: "bir short".into(),
            description: String::new(),
            why: String::new(),
            chat_message: None,
            model: String::new(),
            input_tokens: 0,
            output_tokens: 0,
            cost_usd: None,
        };
        store.sync_shorts(id, &[short(10.0), short(100.0)]).unwrap();
        let approved = store.shorts(id).unwrap()[0].id;
        store
            .set_short_status(approved, ShortStatus::Approved, None)
            .unwrap();

        paths.stream_dir(id).unwrap();
        let files = [
            paths.chat_path(id),
            paths.audio_path(id),
            paths.transcript_path(id),
            paths.transcript_meta_path(id),
            paths.signals_path(id),
            paths.moments_path(id),
            paths.moments_parts_dir(id).join("0000.json"),
            paths.shorts_parts_dir(id).join("recipe.json"),
            paths.framing_path(id),
            paths.layout_parts_dir(id).join("recipe.json"),
            paths.edit_path(id, 1),
            paths.rendered_path(id, 1),
            paths.short_video_path(id, 1),
            paths.rendered_path(id, 2),
        ];
        for file in files.iter().chain([&paths.video_path(&stream)]) {
            fs::create_dir_all(file.parent().unwrap()).unwrap();
            fs::write(file, b"x").unwrap();
        }
        Setup {
            _home: home,
            paths,
            store,
            stream,
        }
    }

    fn twitch() -> Source {
        Source::Twitch {
            vod_id: "1234567890".into(),
        }
    }

    fn statuses(s: &Setup) -> Vec<(String, JobStatus)> {
        s.store
            .jobs(s.stream.id)
            .unwrap()
            .into_iter()
            .map(|job| (job.stage, job.status))
            .collect()
    }

    #[test]
    fn one_stage_and_its_kept_answers() {
        let s = setup(twitch());
        let id = s.stream.id;
        let reset = Pipeline::standard()
            .reset(&s.store, &s.paths, id, "moments", false)
            .unwrap();
        assert_eq!(reset, ["moments"]);
        let pending: Vec<String> = statuses(&s)
            .into_iter()
            .filter(|(_, status)| *status == JobStatus::Pending)
            .map(|(stage, _)| stage)
            .collect();
        assert_eq!(pending, ["moments"]);
        assert!(!s.paths.moments_path(id).exists());
        assert!(!s.paths.moments_parts_dir(id).exists());
        assert!(
            s.paths.shorts_parts_dir(id).exists(),
            "only the stage named"
        );
        assert!(s.paths.video_path(&s.stream).exists());
        assert_eq!(
            s.store.stream(id).unwrap().unwrap().status,
            StreamStatus::Queued
        );
        let shorts = s.store.shorts(id).unwrap();
        assert_eq!(shorts.len(), 2, "shorts stay until the next run");
        assert_eq!(shorts[0].status, ShortStatus::Approved);
    }

    #[test]
    fn from_a_stage_on_keeps_the_video_and_the_edits() {
        let s = setup(twitch());
        let id = s.stream.id;
        let reset = Pipeline::standard()
            .reset(&s.store, &s.paths, id, "metadata", true)
            .unwrap();
        assert_eq!(reset.len(), Pipeline::standard().stage_names().len());
        assert!(statuses(&s).iter().all(|(_, st)| *st == JobStatus::Pending));
        assert!(s.paths.video_path(&s.stream).exists(), "not named, kept");
        for gone in [
            s.paths.chat_path(id),
            s.paths.audio_path(id),
            s.paths.transcript_path(id),
            s.paths.signals_path(id),
            s.paths.framing_path(id),
            s.paths.layout_parts_dir(id),
            s.paths.rendered_path(id, 1),
            s.paths.rendered_path(id, 2),
        ] {
            assert!(!gone.exists(), "{}", gone.display());
        }
        assert!(s.paths.edit_path(id, 1).exists(), "the user's edit");
        assert!(s.paths.short_video_path(id, 1).exists());

        let s = setup(twitch());
        let reset = Pipeline::standard()
            .reset(&s.store, &s.paths, s.stream.id, "framing", true)
            .unwrap();
        assert_eq!(reset, ["framing", "layout", "render"]);
        assert!(s.paths.moments_path(s.stream.id).exists());
        assert_eq!(statuses(&s)[7].1, JobStatus::Done, "shorts");
    }

    #[test]
    fn the_video_goes_only_when_named_and_never_a_local_file() {
        let s = setup(twitch());
        Pipeline::standard()
            .reset(&s.store, &s.paths, s.stream.id, "video", false)
            .unwrap();
        assert!(!s.paths.video_path(&s.stream).exists());
        assert!(s.paths.audio_path(s.stream.id).exists());

        let videos = tempfile::tempdir().unwrap();
        let s = setup(Source::File(videos.path().join("vod.mp4")));
        Pipeline::standard()
            .reset(&s.store, &s.paths, s.stream.id, "video", true)
            .unwrap();
        assert!(
            s.paths.video_path(&s.stream).exists(),
            "the user's own file"
        );
    }

    #[test]
    fn refuses_what_it_cannot_do() {
        let s = setup(twitch());
        let pipeline = Pipeline::standard();
        let err = pipeline
            .reset(&s.store, &s.paths, s.stream.id, "upload", false)
            .unwrap_err();
        assert!(matches!(err, Error::UnknownStage { .. }));
        assert!(err.to_string().contains("metadata, video"), "{err}");
        assert!(matches!(
            pipeline.reset(&s.store, &s.paths, 99, "moments", false),
            Err(Error::StreamNotFound(99))
        ));
        s.store
            .set_stream_status(s.stream.id, StreamStatus::Running, None)
            .unwrap();
        assert!(matches!(
            pipeline.reset(&s.store, &s.paths, s.stream.id, "moments", false),
            Err(Error::StreamRunning(_))
        ));
        assert!(s.paths.moments_path(s.stream.id).exists());
    }
}
