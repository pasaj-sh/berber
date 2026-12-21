//! Deleting what berber made: a stream, a short, a downloaded video or a speech model. Only
//! berber's own files under its data folder go; a local video the user added and the shorts
//! exported to the output folder are never touched.

use std::fs;
use std::io::ErrorKind as IoKind;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::settings::WhisperModel;
use crate::store::{ShortStatus, Stream, StreamStatus};
use crate::{Error, Models, Paths, Result, Source, Store, models};

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Removed {
    pub freed: u64,
    /// A folder that could not be deleted after its database rows were; nothing refers to it.
    pub left: Option<PathBuf>,
}

/// What removing a stream would delete, and what it would keep.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StreamFootprint {
    /// Everything in the stream's folder, the downloaded video included.
    pub total: u64,
    /// The video berber downloaded, while it is there.
    pub video: Option<u64>,
    pub transcript: bool,
    pub shorts: usize,
    pub approved: usize,
    pub exported: usize,
    /// The user's own video, which stays.
    pub own_file: Option<PathBuf>,
}

pub fn footprint(store: &Store, paths: &Paths, stream_id: i64) -> Result<StreamFootprint> {
    let stream = find(store, stream_id)?;
    let shorts = store.shorts(stream_id)?;
    let video = match &stream.source {
        Source::Twitch { .. } => fs::metadata(paths.video_path(&stream))
            .ok()
            .map(|meta| meta.len()),
        Source::File(_) => None,
    };
    Ok(StreamFootprint {
        total: size(&paths.stream_dir_path(stream_id)),
        video,
        transcript: paths.transcript_path(stream_id).is_file(),
        shorts: shorts.len(),
        approved: shorts
            .iter()
            .filter(|s| s.status == ShortStatus::Approved)
            .count(),
        exported: shorts.iter().filter(|s| s.exported_to.is_some()).count(),
        own_file: match stream.source {
            Source::File(path) => Some(path),
            Source::Twitch { .. } => None,
        },
    })
}

/// Deletes the stream's rows and its folder. The folder is first moved aside, so a failure
/// either changes nothing or leaves only that moved folder behind, in `left`.
pub fn stream(store: &Store, paths: &Paths, stream_id: i64) -> Result<Removed> {
    let stream = find(store, stream_id)?;
    if stream.status == StreamStatus::Running {
        return Err(Error::StreamRunning(stream_id));
    }
    let dir = paths.stream_dir_path(stream_id);
    let mut kept: Vec<PathBuf> = store
        .shorts(stream_id)?
        .into_iter()
        .filter_map(|s| s.exported_to)
        .collect();
    if let Source::File(path) = &stream.source {
        kept.push(path.clone());
    }
    refuse_kept(&dir, &kept)?;
    discard(paths, &dir, &format!("stream-{stream_id}"), || {
        store.remove_stream(stream_id)
    })
}

/// Deletes one short: its row, and its folder with the video, thumbnail and edit. A copy
/// exported to the output folder stays.
pub fn short(store: &Store, paths: &Paths, short_id: i64) -> Result<Removed> {
    let short = store.short(short_id)?;
    let stream = find(store, short.stream_id)?;
    if stream.status == StreamStatus::Running {
        return Err(Error::StreamRunning(stream.id));
    }
    let dir = paths.short_dir(stream.id, short.position);
    refuse_kept(&dir, short.exported_to.as_slice())?;
    let label = format!("short-{}-{}", stream.id, short.position);
    discard(paths, &dir, &label, || store.remove_short(short_id))
}

/// Deletes the video berber downloaded for a finished stream, keeping everything made from
/// it. Returns the bytes freed.
pub fn source_video(store: &Store, paths: &Paths, stream_id: i64) -> Result<u64> {
    let stream = find(store, stream_id)?;
    if let Source::File(path) = &stream.source {
        return Err(Error::OwnFile(path.clone()));
    }
    match stream.status {
        StreamStatus::Running => return Err(Error::StreamRunning(stream_id)),
        StreamStatus::Done => {}
        _ => return Err(Error::StreamNotDone(stream_id)),
    }
    let video = paths.video_path(&stream);
    let freed = fs::metadata(&video).map(|meta| meta.len()).unwrap_or(0);
    match fs::remove_file(&video) {
        Err(err) if err.kind() != IoKind::NotFound => Err(Error::io(&video)(err)),
        _ => Ok(freed),
    }
}

/// The stream's downloaded video was deleted to free up space; its finished work stays, but
/// anything that reads the video needs it downloaded again.
pub fn video_removed(paths: &Paths, stream: &Stream) -> bool {
    matches!(stream.source, Source::Twitch { .. })
        && stream.status == StreamStatus::Done
        && !paths.video_path(stream).exists()
}

/// Deletes a downloaded speech model, unless a transcription may be reading it. The voice
/// activity model the others share stays. Returns the bytes freed.
pub fn model(store: &Store, models: &Models, model: WhisperModel) -> Result<u64> {
    if store.stage_running("transcript")? {
        return Err(Error::ModelInUse(model));
    }
    let path = models.path(models::file(model));
    let freed = fs::metadata(&path).map(|meta| meta.len()).unwrap_or(0);
    match fs::remove_file(&path) {
        Err(err) if err.kind() != IoKind::NotFound => Err(Error::io(&path)(err)),
        _ => Ok(freed),
    }
}

fn find(store: &Store, stream_id: i64) -> Result<Stream> {
    store
        .stream(stream_id)?
        .ok_or(Error::StreamNotFound(stream_id))
}

fn refuse_kept(dir: &Path, kept: &[PathBuf]) -> Result<()> {
    match kept.iter().find(|path| path.starts_with(dir)) {
        Some(path) => Err(Error::OwnFile(path.clone())),
        None => Ok(()),
    }
}

/// Moves `dir` to the trash, runs `forget` and empties the trash; puts `dir` back if
/// `forget` fails.
fn discard(
    paths: &Paths,
    dir: &Path,
    label: &str,
    forget: impl FnOnce() -> Result<()>,
) -> Result<Removed> {
    empty_trash(paths);
    let freed = size(dir);
    let moved = to_trash(paths, dir, label)?;
    if let Err(err) = forget() {
        if let Some(moved) = &moved {
            let _ = fs::rename(moved, dir);
        }
        return Err(err);
    }
    let left = moved.filter(|moved| fs::remove_dir_all(moved).is_err());
    let _ = fs::remove_dir(trash_dir(paths));
    Ok(Removed { freed, left })
}

fn trash_dir(paths: &Paths) -> PathBuf {
    paths.data_dir().join("trash")
}

fn to_trash(paths: &Paths, dir: &Path, label: &str) -> Result<Option<PathBuf>> {
    if !dir.exists() {
        return Ok(None);
    }
    let trash = crate::paths::create(trash_dir(paths))?;
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let target = trash.join(format!("{label}-{nanos}"));
    fs::rename(dir, &target).map_err(Error::io(dir))?;
    Ok(Some(target))
}

/// Tries again to delete what an earlier removal could not.
fn empty_trash(paths: &Paths) {
    let Ok(entries) = fs::read_dir(trash_dir(paths)) else {
        return;
    };
    for entry in entries.flatten() {
        let _ = fs::remove_dir_all(entry.path());
    }
}

fn size(path: &Path) -> u64 {
    let Ok(meta) = fs::symlink_metadata(path) else {
        return 0;
    };
    if !meta.is_dir() {
        return meta.len();
    }
    fs::read_dir(path)
        .map(|entries| entries.flatten().map(|entry| size(&entry.path())).sum())
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Pipeline;
    use crate::store::{JobStatus, NewShort};

    struct Home {
        _dir: tempfile::TempDir,
        root: PathBuf,
        paths: Paths,
        store: Store,
    }

    fn home() -> Home {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().to_path_buf();
        let paths = Paths::portable(root.join("berber"));
        let store = Store::open(&paths.db_path()).unwrap();
        Home {
            _dir: dir,
            root,
            paths,
            store,
        }
    }

    fn new_short(start: f64) -> NewShort {
        NewShort {
            ranges: vec![(start, start + 30.0)],
            score: 8.0,
            title: "a made up short".into(),
            description: String::new(),
            why: String::new(),
            chat_message: None,
            model: String::new(),
            input_tokens: 0,
            output_tokens: 0,
            cost_usd: None,
        }
    }

    fn write(path: &Path, bytes: usize) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, vec![0u8; bytes]).unwrap();
    }

    /// A finished stream with a downloaded video, a transcript and two shorts, the first
    /// approved and exported to `out`.
    fn finished(h: &Home, source: Source) -> (Stream, PathBuf) {
        let stream = h.store.add_stream(&source).unwrap().stream;
        let id = stream.id;
        h.store
            .set_stream_status(id, StreamStatus::Done, None)
            .unwrap();
        if matches!(source, Source::Twitch { .. }) {
            write(&h.paths.video_path(&stream), 1000);
        }
        write(&h.paths.transcript_path(id), 10);
        h.store
            .sync_shorts(id, &[new_short(10.0), new_short(100.0)])
            .unwrap();
        let shorts = h.store.shorts(id).unwrap();
        for short in &shorts {
            write(&h.paths.short_video_path(id, short.position), 100);
            write(&h.paths.thumbnail_path(id, short.position), 5);
            write(&h.paths.edit_path(id, short.position), 5);
        }
        h.store.approve(shorts[0].id).unwrap();
        let out = h.root.join("Videos/Berber/a-made-up-stream");
        let exported = out.join("01-a-made-up-short.mp4");
        write(&exported, 100);
        write(&exported.with_extension("txt"), 10);
        h.store.set_exported(shorts[0].id, &exported).unwrap();
        let stream = h.store.stream(id).unwrap().unwrap();
        (stream, exported)
    }

    fn twitch() -> Source {
        Source::Twitch {
            vod_id: "1234567890".into(),
        }
    }

    #[test]
    fn footprint_counts_what_would_go() {
        let h = home();
        let (stream, _) = finished(&h, twitch());
        let footprint = footprint(&h.store, &h.paths, stream.id).unwrap();
        assert_eq!(
            footprint,
            StreamFootprint {
                total: 1000 + 10 + 2 * 110,
                video: Some(1000),
                transcript: true,
                shorts: 2,
                approved: 1,
                exported: 1,
                own_file: None,
            }
        );
    }

    #[test]
    fn removing_a_stream_deletes_its_rows_and_folder_but_not_exports() {
        let h = home();
        let (stream, exported) = finished(&h, twitch());
        let (other, _) = finished(
            &h,
            Source::Twitch {
                vod_id: "1234567891".into(),
            },
        );

        let removed = super::stream(&h.store, &h.paths, stream.id).unwrap();
        assert_eq!(removed.freed, 1000 + 10 + 2 * 110);
        assert_eq!(removed.left, None);
        assert!(h.store.stream(stream.id).unwrap().is_none());
        assert!(h.store.shorts(stream.id).unwrap().is_empty());
        assert!(h.store.jobs(stream.id).unwrap().is_empty());
        assert!(!h.paths.stream_dir_path(stream.id).exists());
        assert!(exported.is_file());
        assert!(exported.with_extension("txt").is_file());
        assert!(h.paths.stream_dir_path(other.id).is_dir());
        assert_eq!(h.store.shorts(other.id).unwrap().len(), 2);
        assert!(!trash_dir(&h.paths).exists(), "nothing left in the trash");
        assert!(matches!(
            super::stream(&h.store, &h.paths, stream.id),
            Err(Error::StreamNotFound(_))
        ));
    }

    #[test]
    fn removing_a_local_stream_keeps_the_users_video() {
        let h = home();
        let own = h.root.join("Videos/my-stream.mkv");
        write(&own, 500);
        let (stream, _) = finished(&h, Source::File(own.clone()));
        let footprint = footprint(&h.store, &h.paths, stream.id).unwrap();
        assert_eq!(footprint.video, None);
        assert_eq!(footprint.own_file, Some(own.clone()));

        assert!(matches!(
            source_video(&h.store, &h.paths, stream.id),
            Err(Error::OwnFile(_))
        ));
        super::stream(&h.store, &h.paths, stream.id).unwrap();
        assert!(own.is_file());
        assert_eq!(fs::read(&own).unwrap().len(), 500);
    }

    #[test]
    fn files_inside_the_folder_that_are_not_berbers_stop_the_removal() {
        let h = home();
        let (stream, _) = finished(&h, twitch());
        let short = h.store.shorts(stream.id).unwrap()[1].clone();
        let inside = h
            .paths
            .short_dir(stream.id, short.position)
            .join("mine.mp4");
        write(&inside, 10);
        h.store.set_exported(short.id, &inside).unwrap();

        assert!(matches!(
            super::stream(&h.store, &h.paths, stream.id),
            Err(Error::OwnFile(_))
        ));
        assert!(matches!(
            super::short(&h.store, &h.paths, short.id),
            Err(Error::OwnFile(_))
        ));
        assert!(h.store.stream(stream.id).unwrap().is_some());
        assert!(inside.is_file());
    }

    #[test]
    fn a_running_stream_is_not_removed_behind_its_worker() {
        let h = home();
        let (stream, _) = finished(&h, twitch());
        h.store
            .set_stream_status(stream.id, StreamStatus::Running, None)
            .unwrap();
        let short = h.store.shorts(stream.id).unwrap()[0].id;
        assert!(matches!(
            super::stream(&h.store, &h.paths, stream.id),
            Err(Error::StreamRunning(_))
        ));
        assert!(matches!(
            super::short(&h.store, &h.paths, short),
            Err(Error::StreamRunning(_))
        ));
        assert!(matches!(
            source_video(&h.store, &h.paths, stream.id),
            Err(Error::StreamRunning(_))
        ));
        assert!(h.paths.stream_dir_path(stream.id).is_dir());
    }

    #[test]
    fn a_failed_database_delete_puts_the_folder_back() {
        let h = home();
        let dir = h.paths.stream_dir_path(7);
        write(&dir.join("transcript.jsonl"), 10);
        let result = discard(&h.paths, &dir, "stream-7", || Err(Error::StreamNotFound(7)));
        assert!(matches!(result, Err(Error::StreamNotFound(7))));
        assert!(dir.join("transcript.jsonl").is_file());
    }

    #[test]
    fn removing_a_short_deletes_its_files_and_row_only() {
        let h = home();
        let (stream, exported) = finished(&h, twitch());
        let shorts = h.store.shorts(stream.id).unwrap();
        let (gone, kept) = (&shorts[0], &shorts[1]);

        let removed = short(&h.store, &h.paths, gone.id).unwrap();
        assert_eq!(removed.freed, 110);
        assert!(matches!(h.store.short(gone.id), Err(Error::NoSuchShort(_))));
        assert!(!h.paths.short_dir(stream.id, gone.position).exists());
        assert!(exported.is_file());
        assert!(exported.with_extension("txt").is_file());
        assert!(h.paths.short_video_path(stream.id, kept.position).is_file());
        assert!(h.paths.video_path(&stream).is_file());
        assert_eq!(
            h.store.shorts(stream.id).unwrap(),
            std::slice::from_ref(kept)
        );
        assert_eq!(
            h.store.decisions(gone.id).unwrap().len(),
            1,
            "the approval stays in the history"
        );
    }

    #[test]
    fn freeing_up_space_deletes_only_the_downloaded_video() {
        let h = home();
        let (stream, _) = finished(&h, twitch());
        assert!(!video_removed(&h.paths, &stream));
        assert_eq!(source_video(&h.store, &h.paths, stream.id).unwrap(), 1000);
        assert!(!h.paths.video_path(&stream).exists());
        assert!(h.paths.transcript_path(stream.id).is_file());
        assert_eq!(h.store.shorts(stream.id).unwrap().len(), 2);
        assert!(video_removed(&h.paths, &stream));
        assert_eq!(source_video(&h.store, &h.paths, stream.id).unwrap(), 0);

        h.store
            .set_stream_status(stream.id, StreamStatus::Failed, None)
            .unwrap();
        assert!(matches!(
            source_video(&h.store, &h.paths, stream.id),
            Err(Error::StreamNotDone(_))
        ));
    }

    #[test]
    fn downloading_again_resets_only_the_video_stage() {
        let h = home();
        let (stream, _) = finished(&h, twitch());
        let names = Pipeline::standard().stage_names();
        h.store.ensure_jobs(stream.id, &names).unwrap();
        for name in &names {
            h.store
                .set_job_status(stream.id, name, JobStatus::Done, None)
                .unwrap();
        }
        source_video(&h.store, &h.paths, stream.id).unwrap();
        Pipeline::standard()
            .reset(&h.store, &h.paths, stream.id, "video", false)
            .unwrap();
        let pending: Vec<String> = h
            .store
            .jobs(stream.id)
            .unwrap()
            .into_iter()
            .filter(|job| job.status != JobStatus::Done)
            .map(|job| job.stage)
            .collect();
        assert_eq!(pending, ["video"]);
        assert_eq!(h.store.shorts(stream.id).unwrap().len(), 2);
    }

    #[test]
    fn removing_a_model_keeps_the_shared_voice_model() {
        let h = home();
        let models = Models::new(&h.paths).unwrap();
        let fast = models.path(models::file(WhisperModel::Fast));
        let vad = models.path(&models::VAD);
        write(&fast, 64);
        write(&vad, 8);

        let id = h.store.add_stream(&twitch()).unwrap().stream.id;
        h.store.ensure_jobs(id, &["transcript"]).unwrap();
        h.store
            .set_job_status(id, "transcript", JobStatus::Running, None)
            .unwrap();
        assert!(matches!(
            model(&h.store, &models, WhisperModel::Fast),
            Err(Error::ModelInUse(WhisperModel::Fast))
        ));
        assert!(fast.is_file());

        h.store
            .set_job_status(id, "transcript", JobStatus::Done, None)
            .unwrap();
        assert_eq!(model(&h.store, &models, WhisperModel::Fast).unwrap(), 64);
        assert!(!fast.exists());
        assert!(vad.is_file());
        assert_eq!(model(&h.store, &models, WhisperModel::Fast).unwrap(), 0);
        assert!(matches!(
            models.require(WhisperModel::Fast),
            Err(Error::ModelMissing(WhisperModel::Fast))
        ));
    }
}
