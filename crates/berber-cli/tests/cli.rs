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
