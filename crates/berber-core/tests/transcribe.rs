use std::process::Command;

use berber_core::pipeline::{Cancel, Env, Outcome};
use berber_core::settings::WhisperModel;
use berber_core::{Models, Paths, Pipeline, Settings, Source, Store, Tools, transcript};
use sha2::{Digest, Sha256};

/// whisper.cpp's own sample: eleven seconds of a speech by John F. Kennedy.
const SAMPLE: &str = "https://raw.githubusercontent.com/ggml-org/whisper.cpp/\
                      2eeeba56e9edd762b4b38467bab96c2517163158/samples/jfk.wav";
const SAMPLE_SHA256: &str = "59dfb9a4acb36fe2a2affc14bacbee2920ff435cb13cc314a08c13f66ba7860e";

#[test]
#[ignore = "downloads the fast speech model (265 MB) from Hugging Face"]
fn transcribes_speech_with_the_fast_model() {
    let found = |tool: &str| {
        Command::new(tool)
            .arg("-version")
            .output()
            .is_ok_and(|out| out.status.success())
    };
    if !found("ffmpeg") || !found("ffprobe") {
        eprintln!("skipped: ffmpeg or ffprobe is not on PATH");
        return;
    }

    let home = tempfile::tempdir().unwrap();
    let paths = Paths::portable(home.path());
    let audio = home.path().join("jfk.wav");
    let bytes = ureq::get(SAMPLE)
        .call()
        .unwrap()
        .body_mut()
        .read_to_vec()
        .unwrap();
    let digest: String = Sha256::digest(&bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    assert_eq!(digest, SAMPLE_SHA256);
    std::fs::write(&audio, bytes).unwrap();

    let models = Models::new(&paths).unwrap();
    assert!(
        models
            .install(WhisperModel::Fast, &mut |_: &str, _, _| {})
            .unwrap()
    );
    assert!(
        !models
            .install(WhisperModel::Fast, &mut |_: &str, _, _| {})
            .unwrap()
    );

    let store = Store::open(&paths.db_path()).unwrap();
    let tools = Tools::new(&paths).unwrap();
    let settings = Settings {
        whisper_model: WhisperModel::Fast,
        ..Settings::default()
    };
    let env = Env {
        store: &store,
        paths: &paths,
        tools: &tools,
        settings: &settings,
    };
    let source = Source::parse(audio.to_str().unwrap()).unwrap();
    let id = store.add_stream(&source).unwrap().stream.id;
    let mut events = Vec::new();
    let outcome = Pipeline::standard()
        .run_stream(env, id, &Cancel::default(), &mut |e| events.push(e))
        .unwrap();
    assert_eq!(outcome, Outcome::Done, "{events:?}");

    let segments = transcript::read(&paths.transcript_path(id)).unwrap();
    let text: String = segments
        .iter()
        .map(|s| s.text.as_str())
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase();
    assert!(
        text.contains("ask not what your country can do for you"),
        "{text}"
    );
    let words: Vec<_> = segments.iter().flat_map(|s| &s.words).collect();
    assert!(words.len() >= 20, "{words:?}");
    assert!(words.windows(2).all(|w| w[0].start <= w[1].start));
    assert!(words.iter().all(|w| w.start <= w.end && w.end <= 11.1));
    assert!(words.iter().all(|w| (0.0..=1.0).contains(&w.prob)));

    let meta = transcript::read_meta(&paths.transcript_meta_path(id)).unwrap();
    assert_eq!(meta.primary, "en");
    assert_eq!(meta.languages.keys().collect::<Vec<_>>(), ["en"]);
    assert!(segments.iter().all(|s| s.lang == "en"));
    assert_eq!(meta.model, WhisperModel::Fast);
    assert!((meta.duration_s - 11.0).abs() < 0.1, "{meta:?}");
    assert!(!paths.transcript_parts_dir(id).exists());
}
