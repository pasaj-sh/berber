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
        paths.contains(&home.join("data/berber.db").display().to_string()),
        "{paths}"
    );
    assert!(
        paths.contains(&home.join("config/config.toml").display().to_string()),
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

    assert!(stdout(home, &["list"]).contains("failed"));
    let err = stderr_of_failure(home, &["status", "9"]);
    assert!(err.contains("no stream #9"), "{err}");
    let err = stderr_of_failure(home, &["run", "9"]);
    assert!(err.contains("no stream #9"), "{err}");
}
