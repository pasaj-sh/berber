use std::path::Path;

use assert_cmd::Command;
use assert_cmd::cargo::cargo_bin_cmd;

fn berber(home: &Path) -> Command {
    let mut cmd = cargo_bin_cmd!("berber");
    cmd.env("BERBER_HOME", home);
    cmd
}

fn stdout(home: &Path, args: &[&str]) -> String {
    let output = berber(home)
        .args(args)
        .assert()
        .success()
        .get_output()
        .clone();
    String::from_utf8(output.stdout).unwrap()
}

fn stderr_of_failure(home: &Path, args: &[&str]) -> String {
    let output = berber(home)
        .args(args)
        .assert()
        .failure()
        .get_output()
        .clone();
    String::from_utf8(output.stderr).unwrap()
}

#[test]
fn add_list_config_remove() {
    let home = tempfile::tempdir().unwrap();
    let home = home.path();

    let paths = stdout(home, &["paths"]);
    assert!(
        paths.contains(&home.join("data").join("berber.db").display().to_string()),
        "{paths}"
    );
    assert!(
        paths.contains(
            &home
                .join("config")
                .join("config.toml")
                .display()
                .to_string()
        ),
        "{paths}"
    );

    assert!(stdout(home, &["list"]).contains("berber add"));

    let url = "https://www.twitch.tv/videos/1234567890";
    assert_eq!(stdout(home, &["add", url]), "added #1 twitch 1234567890\n");
    assert_eq!(
        stdout(home, &["add", url]),
        "already added #1 twitch 1234567890\n"
    );

    let video = home.join("vod.mp4");
    std::fs::write(&video, b"").unwrap();
    let video = video.canonicalize().unwrap();
    assert_eq!(
        stdout(home, &["add", video.to_str().unwrap()]),
        format!("added #2 file {}\n", video.display())
    );

    let err = stderr_of_failure(home, &["add", "https://kick.com/video/abc"]);
    assert!(err.contains("Kick links are not supported yet"), "{err}");

    let list = stdout(home, &["list"]);
    assert_eq!(list.lines().count(), 3, "{list}");
    assert!(
        list.contains("#1") && list.contains("twitch") && list.contains("queued"),
        "{list}"
    );
    assert!(list.contains(&video.display().to_string()), "{list}");

    assert!(stdout(home, &["config"]).contains("language = tr\n"));
    assert_eq!(
        stdout(home, &["config", "set", "language", "en"]),
        "language = en\n"
    );
    assert_eq!(stdout(home, &["config", "get", "language"]), "en\n");
    let err = stderr_of_failure(home, &["config", "set", "profile", "nope"]);
    assert!(err.contains("invalid value `nope` for profile"), "{err}");
    stderr_of_failure(home, &["config", "get", "nope"]);

    assert_eq!(stdout(home, &["remove", "1"]), "removed #1\n");
    stderr_of_failure(home, &["remove", "1"]);
    let list = stdout(home, &["list"]);
    assert_eq!(list.lines().count(), 2, "{list}");
    assert!(!list.contains("twitch"), "{list}");

    let err = stderr_of_failure(home, &["remove", "2", "--video"]);
    assert!(err.contains("berber never deletes it"), "{err}");
    assert_eq!(stdout(home, &["remove", "2"]), "removed #2\n");
    assert!(video.is_file(), "the user's own video stays");
}

#[test]
fn tools_without_any_installed() {
    let home = tempfile::tempdir().unwrap();
    let empty = home.path().join("empty-path");
    std::fs::create_dir(&empty).unwrap();
    let run = |args: &[&str]| {
        let output = berber(home.path())
            .env("PATH", &empty)
            .args(args)
            .assert()
            .success()
            .get_output()
            .clone();
        String::from_utf8(output.stdout).unwrap()
    };

    let status = run(&["tools"]);
    let lines: Vec<&str> = status.lines().collect();
    assert_eq!(lines.len(), 4, "{status}");
    assert!(lines[0].starts_with("TOOL"), "{status}");
    for (line, tool) in lines[1..].iter().zip(["ffmpeg", "ffprobe", "yt-dlp"]) {
        let words: Vec<&str> = line.split_whitespace().collect();
        assert_eq!(words, [tool, "missing", "-", "-", "-"], "{status}");
    }
    assert!(home.path().join("data/tools").is_dir());

    let update = run(&["tools", "update"]);
    assert_eq!(update.lines().count(), 3, "{update}");
    assert!(
        update
            .lines()
            .all(|line| line.ends_with("missing; run `berber tools install`")),
        "{update}"
    );
}

#[test]
fn run_and_status_without_tools() {
    let home = tempfile::tempdir().unwrap();
    let home = home.path();
    let empty = home.join("empty-path");
    std::fs::create_dir(&empty).unwrap();
    let video = home.join("vod.mp4");
    std::fs::write(&video, b"").unwrap();

    assert_eq!(
        stdout(home, &["run"]),
        "nothing to run; every stream is done\n"
    );
    stdout(home, &["add", video.to_str().unwrap()]);

    let output = berber(home)
        .env("PATH", &empty)
        .args(["run"])
        .assert()
        .failure()
        .get_output()
        .clone();
    let out = String::from_utf8(output.stdout).unwrap();
    let err = String::from_utf8(output.stderr).unwrap();
    let missing = "ffprobe is not installed; run `berber tools install`";
    assert!(out.contains("#1 metadata...\n"), "{out}");
    assert!(
        out.contains(&format!("#1 metadata failed: {missing}")),
        "{out}"
    );
    assert!(err.contains("1 of 1 streams failed"), "{err}");

    let status = stdout(home, &["status", "1"]);
    let lines: Vec<&str> = status.lines().collect();
    let video = video.canonicalize().unwrap();
    assert_eq!(lines[0], format!("#1 {}", video.display()), "{status}");
    assert!(status.contains("  kind      file  "), "{status}");
    assert!(status.contains("  duration  -\n"), "{status}");
    assert!(status.contains("  status    failed\n"), "{status}");
    let metadata = lines.iter().find(|l| l.starts_with("metadata")).unwrap();
    let words: Vec<&str> = metadata.split_whitespace().take(3).collect();
    assert_eq!(words, ["metadata", "failed", "0%"], "{status}");
    assert!(metadata.ends_with(missing), "{status}");
    let stages: Vec<&str> = lines
        .iter()
        .skip_while(|l| !l.starts_with("STAGE"))
        .skip(1)
        .map(|l| l.split_whitespace().next().unwrap())
        .collect();
    assert_eq!(
        stages,
        [
            "metadata",
            "video",
            "chat",
            "audio",
            "transcript",
            "signals",
            "moments",
            "shorts",
            "framing",
            "layout",
            "render"
        ],
        "{status}"
    );
    for stage in &lines[lines.len() - 3..] {
        let words: Vec<&str> = stage.split_whitespace().collect();
        assert_eq!(words[1..], ["pending", "0%"], "{status}");
    }

    assert!(stdout(home, &["list"]).contains("failed"));
    let err = stderr_of_failure(home, &["status", "9"]);
    assert!(err.contains("no stream #9"), "{err}");
    let err = stderr_of_failure(home, &["run", "9"]);
    assert!(err.contains("no stream #9"), "{err}");
}

#[test]
fn chat_lines() {
    let home = tempfile::tempdir().unwrap();
    let home = home.path();
    let err = stderr_of_failure(home, &["chat", "1"]);
    assert!(err.contains("no stream #1"), "{err}");

    stdout(home, &["add", "https://www.twitch.tv/videos/1234567890"]);
    let err = stderr_of_failure(home, &["chat", "1"]);
    assert!(
        err.contains("the chat of #1 has not been fetched yet; run `berber run 1`"),
        "{err}"
    );

    let dir = home.join("data/streams/1");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("chat.jsonl"),
        concat!(
            r##"{"offset_s":155,"user":"viewer_one","color":"#DAA520","text":"YAYIN BAŞLADI","badges":["subscriber/3"]}"##,
            "\n",
            r#"{"offset_s":3725.4,"user":"b","text":"selamlar"}"#,
            "\n",
            r#"{"offset_s":40000,"user":"c","text":"late"}"#,
            "\n",
        ),
    )
    .unwrap();
    assert_eq!(
        stdout(home, &["chat", "1", "--limit", "2"]),
        "0:02:35  viewer_one: YAYIN BAŞLADI\n1:02:05  b: selamlar\n"
    );
    assert_eq!(
        stdout(home, &["chat", "1"]).lines().last(),
        Some("11:06:40  c: late")
    );
}

#[test]
fn local_file_runs_through_every_stage() {
    let home = tempfile::tempdir().unwrap();
    let home = home.path();
    let have = |tool: &str| {
        std::process::Command::new(tool)
            .arg("-version")
            .output()
            .is_ok_and(|out| out.status.success())
    };
    if !have("ffmpeg") || !have("ffprobe") {
        eprintln!("skipped: ffmpeg or ffprobe is not on PATH");
        return;
    }
    let video = home.join("my clip.mp4");
    let made = std::process::Command::new("ffmpeg")
        .args(["-nostdin", "-loglevel", "error", "-f", "lavfi"])
        .args([
            "-i",
            "testsrc=duration=2:size=160x120:rate=10",
            "-f",
            "lavfi",
        ])
        .args([
            "-i",
            "sine=duration=2",
            "-c:v",
            "libx264",
            "-c:a",
            "aac",
            "-shortest",
        ])
        .arg(&video)
        .status()
        .unwrap();
    assert!(made.success());

    stdout(home, &["add", video.to_str().unwrap()]);
    let output = berber(home)
        .args(["run"])
        .assert()
        .failure()
        .get_output()
        .clone();
    let out = String::from_utf8(output.stdout).unwrap();
    assert!(
        out.contains(
            "#1 transcript failed: the balanced speech model is not installed; \
             run `berber models install`\n"
        ),
        "{out}"
    );
    for stage in ["metadata", "video", "chat", "audio"] {
        assert!(out.contains(&format!("#1 {stage} done\n")), "{out}");
    }
    assert!(
        out.contains("#1 chat 100%  no chat for this source\n"),
        "{out}"
    );

    let status = stdout(home, &["status", "1"]);
    assert!(status.contains("  duration  0:00:02\n"), "{status}");
    assert_eq!(status.matches(" done ").count(), 4, "{status}");
    assert_eq!(stdout(home, &["chat", "1"]), "#1 has no chat\n");
    assert!(home.join("data/streams/1/audio.wav").is_file());
    assert!(!home.join("data/streams/1/source.mp4").exists());
}

#[test]
fn models_without_any_installed() {
    let home = tempfile::tempdir().unwrap();
    let home = home.path();
    let out = stdout(home, &["models"]);
    let lines: Vec<&str> = out.lines().collect();
    assert_eq!(lines[0], "  MODEL     STATUS         SIZE  FILE", "{out}");
    let rows: Vec<Vec<&str>> = lines[1..4]
        .iter()
        .map(|l| l.split_whitespace().collect())
        .collect();
    assert_eq!(rows[0][..2], ["fast", "missing"], "{out}");
    assert_eq!(rows[1][..3], ["*", "balanced", "missing"], "{out}");
    assert_eq!(rows[2][..2], ["best", "missing"], "{out}");
    assert!(out.contains("ggml-large-v3-turbo-q8_0.bin"), "{out}");
    assert!(lines[5].starts_with("runs on: "), "{out}");
    assert!(home.join("data/models").is_dir());

    stdout(home, &["config", "set", "whisper_model", "fast"]);
    assert!(stdout(home, &["models"]).contains("* fast"));
    let err = stderr_of_failure(home, &["models", "install", "huge"]);
    assert!(
        err.contains("expected one of: fast, balanced, best"),
        "{err}"
    );
}

#[test]
fn transcript_lines() {
    let home = tempfile::tempdir().unwrap();
    let home = home.path();
    let err = stderr_of_failure(home, &["transcript", "1"]);
    assert!(err.contains("no stream #1"), "{err}");

    stdout(home, &["add", "https://www.twitch.tv/videos/1234567890"]);
    let err = stderr_of_failure(home, &["transcript", "1"]);
    assert!(
        err.contains("#1 has no transcript yet; run `berber run 1`"),
        "{err}"
    );

    let dir = home.join("data/streams/1");
    std::fs::create_dir_all(&dir).unwrap();
    let segment = |start: f64, end: f64, lang: &str, text: &str| {
        format!(
            r#"{{"start":{start},"end":{end},"lang":"{lang}","text":"{text}","words":[{{"start":{start},"end":{end},"word":"{text}","prob":0.9}}]}}"#
        ) + "\n"
    };
    std::fs::write(
        dir.join("transcript.jsonl"),
        segment(12.4, 15.0, "en", "Hello chat.")
            + &segment(3599.0, 3601.5, "tr", "Claude Code'a geçtik.")
            + &segment(3605.2, 3607.0, "tr", "Evet.")
            + &segment(7300.0, 7301.0, "tr", "Son."),
    )
    .unwrap();
    assert_eq!(
        stdout(home, &["transcript", "1", "--limit", "1"]),
        "0:00:12  Hello chat.\n",
        "no tags without the meta file"
    );
    std::fs::write(
        dir.join("transcript.meta.json"),
        r#"{"model":"balanced","model_file":"ggml-large-v3-turbo-q8_0.bin","primary":"tr",
            "languages":{"en":2.6,"tr":5.5},"duration_s":7301.0,"backend":"cpu",
            "created_at":"2026-12-20T14:00:00Z"}"#,
    )
    .unwrap();
    assert_eq!(
        stdout(home, &["transcript", "1", "--limit", "1"]),
        "0:00:12  [en] Hello chat.\n"
    );
    assert_eq!(
        stdout(
            home,
            &["transcript", "1", "--from", "1:00:00", "--limit", "2"]
        ),
        "0:59:59  Claude Code'a geçtik.\n1:00:05  Evet.\n"
    );
    assert_eq!(
        stdout(home, &["transcript", "1", "--from", "60:03"]),
        "1:00:05  Evet.\n2:01:40  Son.\n"
    );
    let err = stderr_of_failure(home, &["transcript", "1", "--from", "an hour"]);
    assert!(err.contains("not a time like 1:02:30"), "{err}");
}

#[test]
fn llm_settings_are_validated() {
    let home = tempfile::tempdir().unwrap();
    let home = home.path();
    let config = stdout(home, &["config"]);
    assert!(config.contains("llm = claude_code\n"), "{config}");
    assert!(config.contains("llm_model = claude-opus-5-5\n"), "{config}");
    assert!(config.contains("llm_effort = auto\n"), "{config}");

    assert_eq!(
        stdout(home, &["config", "set", "llm_model", "claude-haiku-5-5"]),
        "llm_model = claude-haiku-5-5\n"
    );
    let err = stderr_of_failure(home, &["config", "set", "llm_model", "claude-3-opus"]);
    assert!(
        err.contains("expected one of: claude-opus-5-5, claude-sonnet-5-5, claude-haiku-5-5"),
        "{err}"
    );
    let err = stderr_of_failure(home, &["config", "set", "llm_effort", "huge"]);
    assert!(err.contains("invalid value `huge` for llm_effort"), "{err}");
}

#[cfg(unix)]
#[test]
fn llm_test_without_claude_code_installed() {
    let home = tempfile::tempdir().unwrap();
    let output = berber(home.path())
        .env("PATH", "")
        .env("HOME", home.path())
        .args(["llm", "test"])
        .assert()
        .failure()
        .get_output()
        .clone();
    let stdout = String::from_utf8(output.stdout).unwrap();
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(stdout.contains("Claude Code (experimental)"), "{stdout}");
    assert!(stderr.contains("Claude Code is not installed"), "{stderr}");
}

#[test]
fn set_key_needs_a_key() {
    let home = tempfile::tempdir().unwrap();
    let output = berber(home.path())
        .args(["auth", "set-key"])
        .write_stdin("\n")
        .assert()
        .failure()
        .get_output()
        .clone();
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(stderr.contains("no key given"), "{stderr}");
}

#[test]
fn shorts_list_and_detail() {
    use berber_core::chat::ChatMessage;
    use berber_core::store::{NewShort, RejectReason};
    use berber_core::transcript::{self, Segment, Word};
    use berber_core::{Paths, Source, Store};

    let home = tempfile::tempdir().unwrap();
    let home = home.path();
    let err = stderr_of_failure(home, &["shorts", "1"]);
    assert!(err.contains("no stream #1"), "{err}");
    stdout(home, &["add", "https://www.twitch.tv/videos/1234567890"]);
    let err = stderr_of_failure(home, &["shorts", "1"]);
    assert!(
        err.contains("#1 has no shorts yet; run `berber run 1`"),
        "{err}"
    );

    let paths = Paths::portable(home);
    let store = Store::open(&paths.db_path()).unwrap();
    let id = store
        .add_stream(&Source::Twitch {
            vod_id: "1234567890".into(),
        })
        .unwrap()
        .stream
        .id;
    let short = |ranges: Vec<(f64, f64)>, score: f64, title: &str| NewShort {
        ranges,
        score,
        title: title.into(),
        description: "Bir izleyici sordu, cevabı net: siktir et bu hatayı dedi.".into(),
        why: "Soru ve cevap tek başına anlaşılıyor.".into(),
        chat_message: None,
        model: "claude-opus-5-5".into(),
        input_tokens: 15_000,
        output_tokens: 900,
        cost_usd: Some(0.21),
    };
    let mut first = short(
        vec![(3725.0, 3760.0), (3800.0, 3830.5)],
        8.0,
        "Rust mı Go mu?",
    );
    first.chat_message = Some(ChatMessage {
        offset_s: 3700.0,
        user: "viewer_one".into(),
        color: None,
        text: "hocam rust mı go mu, amk derleyicisi bitmiyor".into(),
        badges: Vec::new(),
        emotes: Vec::new(),
    });
    store
        .sync_shorts(
            id,
            &[
                first,
                short(vec![(100.0, 190.0)], 7.0, "Shit happens: deploy hikayesi"),
            ],
        )
        .unwrap();
    let second = store.shorts(id).unwrap()[1].id;
    store
        .reject(second, RejectReason::Other, Some("ekran lazım"))
        .unwrap();

    let words = |start: f64, text: &str| -> Vec<Word> {
        text.split(' ')
            .enumerate()
            .map(|(i, w)| Word {
                start: start + i as f64 * 0.5,
                end: start + i as f64 * 0.5 + 0.4,
                word: w.into(),
                prob: 0.9,
            })
            .collect()
    };
    let segments: Vec<Segment> = [
        (3726.0, "Bence Rust daha iyi bir seçim."),
        (3770.0, "Bu kısım dışarıda kalıyor."),
        (3801.0, "Çünkü derleyici seni koruyor."),
    ]
    .iter()
    .map(|(start, text)| Segment::from_words(words(*start, text), "tr").unwrap())
    .collect();
    paths.stream_dir(id).unwrap();
    transcript::write(&paths.transcript_path(id), &segments).unwrap();

    let list = stdout(home, &["shorts", "1"]);
    let lines: Vec<&str> = list.lines().collect();
    assert_eq!(lines.len(), 4, "{list}");
    assert_eq!(
        lines[3], "1 pending, 0 approved, 1 rejected, 0 shared",
        "{list}"
    );
    assert!(
        lines[0].contains("SCORE") && lines[0].contains("TITLE"),
        "{list}"
    );
    let row: Vec<&str> = lines[1].split_whitespace().collect();
    assert_eq!(
        row,
        [
            "1", "8", "1:02:05", "1:03:51", "1:06", "pending", "Rust", "mı", "Go", "mu?"
        ],
        "{list}"
    );
    assert!(
        lines[2].contains("rejected") && lines[2].contains("S*it happens"),
        "{list}"
    );

    let detail = stdout(home, &["shorts", "1", "1"]);
    assert!(detail.starts_with("1  Rust mı Go mu?\n"), "{detail}");
    assert!(detail.contains("  score     8/10\n"), "{detail}");
    assert!(
        detail.contains("  ranges    1:02:05.0 - 1:02:40.0, 1:03:20.0 - 1:03:50.5  (1:06)\n"),
        "{detail}"
    );
    assert!(
        detail.contains(
            "  chat      viewer_one: hocam rust mı go mu, a*k derleyicisi bitmiyor  (25 s before)\n"
        ),
        "{detail}"
    );
    assert!(
        detail.contains("claude-opus-5-5, 15000 tokens in, 900 out, $0.21"),
        "{detail}"
    );
    assert!(detail.contains("s*ktir et"), "{detail}");
    assert!(
        detail.contains("1:02:06  Bence Rust daha iyi bir seçim.\n"),
        "{detail}"
    );
    assert!(detail.contains("  ... 40 s left out ...\n"), "{detail}");
    assert!(
        detail.contains("1:03:21  Çünkü derleyici seni koruyor."),
        "{detail}"
    );
    assert!(!detail.contains("dışarıda"), "{detail}");

    let rejected = stdout(home, &["shorts", "1", "2"]);
    assert!(
        rejected.contains("  status    rejected: something else\n  note      ekran lazım\n"),
        "{rejected}"
    );

    stdout(home, &["config", "set", "censor", "false"]);
    let raw = stdout(home, &["shorts", "1"]);
    assert!(raw.contains("Shit happens"), "{raw}");

    let err = stderr_of_failure(home, &["shorts", "1", "9"]);
    assert!(err.contains("#1 has no short 9"), "{err}");

    let out = home.join("out");
    let out_arg = out.to_str().unwrap();
    let err = stderr_of_failure(home, &["export", "1", "--to", out_arg]);
    assert!(err.contains("#1 has no approved shorts"), "{err}");
    let err = stderr_of_failure(home, &["export", "1", "1", "--to", out_arg]);
    assert!(
        err.contains("short 1 of #1 is not rendered yet; run `berber render 1 1`"),
        "{err}"
    );
    let video = paths.short_video_path(id, 1);
    std::fs::create_dir_all(video.parent().unwrap()).unwrap();
    std::fs::write(&video, b"mp4").unwrap();
    let exported = stdout(home, &["export", "1", "1", "--to", out_arg]);
    let folder = std::fs::read_dir(&out)
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    let name = folder.file_name().unwrap().to_string_lossy().into_owned();
    assert!(
        name.starts_with("1234567890 20"),
        "named for the stream and its day: {name}"
    );
    let file = folder.join("Rust mı Go mu.mp4");
    assert!(exported.contains(&file.display().to_string()), "{exported}");
    assert_eq!(std::fs::read(&file).unwrap(), b"mp4");
    let text = std::fs::read_to_string(folder.join("Rust mı Go mu.txt")).unwrap();
    assert!(text.starts_with("Rust mı Go mu?\n\nBir izleyici"), "{text}");
    assert!(text.contains("siktir et"), "censoring is off: {text}");

    let err = stderr_of_failure(home, &["render", "1", "9"]);
    assert!(err.contains("#1 has no short 9"), "{err}");
}

#[test]
fn a_reader_that_leaves_early_is_no_error() {
    use std::io::{BufRead, BufReader};
    use std::process::Stdio;

    let home = tempfile::tempdir().unwrap();
    let home = home.path();
    stdout(home, &["add", "https://www.twitch.tv/videos/1234567890"]);
    let dir = home.join("data/streams/1");
    std::fs::create_dir_all(&dir).unwrap();
    let lines: String = (0..50_000)
        .map(|i| format!("{{\"offset_s\":{i},\"user\":\"viewer_{i}\",\"text\":\"mesaj {i}\"}}\n"))
        .collect();
    std::fs::write(dir.join("chat.jsonl"), lines).unwrap();

    let mut child = std::process::Command::new(assert_cmd::cargo::cargo_bin!("berber"))
        .env("BERBER_HOME", home)
        .args(["chat", "1"])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut reader = BufReader::new(child.stdout.take().unwrap());
    let mut first = String::new();
    reader.read_line(&mut first).unwrap();
    assert_eq!(first, "0:00:00  viewer_0: mesaj 0\n");
    drop(reader);
    let output = child.wait_with_output().unwrap();
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{:?}: {stderr}", output.status);
    assert!(stderr.is_empty(), "{stderr}");
}

#[test]
fn rerun_resets_stages_and_what_they_kept() {
    let home = tempfile::tempdir().unwrap();
    let home = home.path();
    stdout(home, &["add", "https://www.twitch.tv/videos/1234567890"]);
    let err = stderr_of_failure(home, &["rerun", "1", "polish"]);
    assert!(err.contains("unknown stage `polish`"), "{err}");
    let err = stderr_of_failure(home, &["rerun", "9", "moments"]);
    assert!(err.contains("no stream #9"), "{err}");

    let dir = home.join("data/streams/1");
    std::fs::create_dir_all(dir.join("moments.parts")).unwrap();
    std::fs::write(dir.join("moments.parts/0000.json"), "{}").unwrap();
    std::fs::write(dir.join("moments.json"), "{}").unwrap();
    std::fs::write(dir.join("source.mp4"), "video").unwrap();
    std::fs::write(dir.join("framing.json"), "{}").unwrap();

    assert_eq!(
        stdout(home, &["rerun", "1", "moments"]),
        "#1 will redo moments\nrun it with `berber run 1`\n"
    );
    assert!(!dir.join("moments.parts").exists());
    assert!(!dir.join("moments.json").exists());
    assert!(dir.join("framing.json").exists());

    let out = stdout(home, &["rerun", "1", "framing", "--from"]);
    assert!(
        out.starts_with("#1 will redo framing, layout, render\n"),
        "{out}"
    );
    assert!(!dir.join("framing.json").exists());
    assert!(dir.join("source.mp4").exists());
}

#[test]
fn decisions_and_what_is_learned_from_them() {
    use berber_core::store::NewShort;
    use berber_core::{Paths, Source, Store};

    let home = tempfile::tempdir().unwrap();
    let home = home.path();
    let paths = Paths::portable(home);
    let store = Store::open(&paths.db_path()).unwrap();
    let id = store
        .add_stream(&Source::Twitch {
            vod_id: "1234567890".into(),
        })
        .unwrap()
        .stream
        .id;
    let short = |start: f64, length: f64, title: &str| NewShort {
        ranges: vec![(start, start + length)],
        score: 8.0,
        title: title.into(),
        description: "Claude'un açıklaması".into(),
        why: String::new(),
        chat_message: None,
        model: "claude-opus-5-5".into(),
        input_tokens: 0,
        output_tokens: 0,
        cost_usd: None,
    };
    store
        .sync_shorts(
            id,
            &[
                short(100.0, 60.0, "Derleyici neden yavaş"),
                short(300.0, 150.0, "Uzun bir anlatım"),
                short(600.0, 160.0, "Bitmeyen bir hikaye"),
                short(900.0, 40.0, "Tatil planlarım"),
            ],
        )
        .unwrap();
    drop(store);

    assert_eq!(
        stdout(home, &["approve", "1", "1"]),
        "  1  approved                Derleyici neden yavaş\n"
    );
    let out = stdout(home, &["reject", "1", "2", "3", "--reason", "too_long"]);
    assert!(out.contains("  2  rejected: too long"), "{out}");
    assert!(out.contains("  3  rejected: too long"), "{out}");
    stdout(
        home,
        &[
            "reject",
            "1",
            "4",
            "--reason",
            "personal",
            "--note",
            "özel hayat",
        ],
    );
    let err = stderr_of_failure(home, &["reject", "1", "1", "--reason", "meh"]);
    assert!(err.contains("too_long, boring, cut_badly"), "{err}");
    let err = stderr_of_failure(home, &["approve", "1", "9"]);
    assert!(err.contains("#1 has no short 9"), "{err}");

    assert_eq!(
        stdout(home, &["title", "1", "1", "Derleyiciler neden yavaş?"]),
        "  1  Derleyiciler neden yavaş?\n"
    );
    let err = stderr_of_failure(home, &["title", "1", "1", " "]);
    assert!(err.contains("a title cannot be empty"), "{err}");
    let out = stdout(
        home,
        &[
            "shared",
            "1",
            "1",
            "--platform",
            "youtube",
            "--url",
            "https://example.com/v/1",
        ],
    );
    assert!(out.contains("approved, on youtube"), "{out}");
    let detail = stdout(home, &["shorts", "1", "1"]);
    assert!(
        detail.starts_with("1  Derleyiciler neden yavaş?\n"),
        "{detail}"
    );
    assert!(
        detail.contains("  claude's  Derleyici neden yavaş\n"),
        "{detail}"
    );
    assert!(
        detail.contains("  posted    https://example.com/v/1\n"),
        "{detail}"
    );
    let list = stdout(home, &["shorts", "1"]);
    assert!(
        list.ends_with("0 pending, 1 approved, 3 rejected, 1 shared\n"),
        "{list}"
    );

    let learned = stdout(home, &["learned"]);
    assert!(
        learned.starts_with("software shorts, from 4 decisions (1 approved, 3 rejected)\n"),
        "{learned}"
    );
    assert!(
        learned
            .contains("  + shorts at most 120 s instead of 180 s, from 2 rejected as too long\n"),
        "{learned}"
    );
    assert!(
        learned.contains("  + stay away from topics like tatil, planlarım"),
        "{learned}"
    );
    assert!(
        learned.contains("  - 1 rejection notes not passed on"),
        "{learned}"
    );
    assert!(
        learned.contains("  | - Keep every short under 120 seconds"),
        "{learned}"
    );
    assert!(
        !learned.contains("özel hayat"),
        "notes stay local: {learned}"
    );

    stdout(home, &["config", "set", "learn_from_notes", "true"]);
    let learned = stdout(home, &["learned"]);
    assert!(learned.contains("  |   - \"özel hayat\""), "{learned}");

    assert_eq!(
        stdout(home, &["pending", "1", "2"]),
        "  2  pending                 Uzun bir anlatım\n"
    );
    let learned = stdout(home, &["learned"]);
    assert!(
        learned.contains("nothing learned yet from 1 rejected as too long (needs 2)"),
        "{learned}"
    );

    assert_eq!(
        stdout(home, &["learned", "--reset"]),
        "forgot what was learned from 7 decisions on software shorts; the history of them stays\n"
    );
    assert!(stdout(home, &["learned"]).contains("  nothing learned yet\n"));
    stdout(home, &["config", "set", "learn", "false"]);
    assert!(stdout(home, &["learned"]).starts_with("learning is off"));
}

#[test]
fn config_describe_lists_every_setting() {
    let home = tempfile::tempdir().unwrap();
    let home = home.path();
    let described = stdout(home, &["config", "describe"]);
    let plain = stdout(home, &["config"]);
    assert_eq!(
        described
            .lines()
            .filter(|line| line.contains(" = "))
            .count(),
        plain.lines().count()
    );
    assert!(
        described.starts_with("[general]\nlanguage = tr\n"),
        "{described}"
    );
    assert!(
        described.contains("min_score = 7\n    the score out of 10 a short needs"),
        "{described}"
    );
    assert!(
        described.contains("    takes 1 to 10; default 7\n"),
        "{described}"
    );
    assert!(described.contains("[brand_kit]\n"), "{described}");
    assert!(
        plain.contains("learn = true\nlearn_from_notes = false\n"),
        "{plain}"
    );
}
