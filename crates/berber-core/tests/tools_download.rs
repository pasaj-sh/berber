use std::process::Command;

use berber_core::tools::{Manifest, Origin, Platform};
use berber_core::{Paths, Tool, Tools};

#[test]
#[ignore = "downloads yt-dlp from GitHub"]
fn downloads_and_runs_ytdlp() {
    let home = tempfile::tempdir().unwrap();
    let tools = Tools::new(&Paths::portable(home.path())).unwrap();
    let mut last = (0, None);
    tools
        .install(
            &[Tool::YtDlp],
            &mut |_: &str, done: u64, total: Option<u64>| last = (done, total),
        )
        .unwrap();
    assert_eq!(Some(last.0), last.1);

    let located = tools.locate(Tool::YtDlp).unwrap();
    assert_eq!(located.origin, Origin::Managed);
    assert!(located.path.starts_with(home.path()));

    let output = Command::new(&located.path)
        .arg("--version")
        .output()
        .unwrap();
    assert!(output.status.success());
    let version = String::from_utf8(output.stdout).unwrap();
    let manifest = Manifest::load(&tools.manifest_path()).unwrap();
    let entry = manifest.get(Tool::YtDlp).unwrap();
    assert_eq!(version.trim(), entry.release);
    assert_eq!(entry.sha256.len(), 64);
}

#[test]
#[ignore = "downloads ffmpeg and ffprobe"]
fn downloads_an_ffmpeg_that_draws_captions() {
    let home = tempfile::tempdir().unwrap();
    let dir = home.path().join("tools");
    std::fs::create_dir(&dir).unwrap();
    let tools = Tools::with(dir, None, Platform::current());
    tools
        .install(
            &[Tool::Ffmpeg, Tool::Ffprobe],
            &mut |_: &str, _: u64, _: Option<u64>| {},
        )
        .unwrap();
    for tool in [Tool::Ffmpeg, Tool::Ffprobe] {
        let located = tools.locate(tool).unwrap();
        assert_eq!(located.origin, Origin::Managed);
        assert!(berber_core::tools::version(tool, &located.path).is_some());
    }
    let ffmpeg = tools.locate(Tool::Ffmpeg).unwrap().path;
    let output = Command::new(ffmpeg)
        .args(["-hide_banner", "-filters"])
        .output()
        .unwrap();
    let filters = String::from_utf8_lossy(&output.stdout).into_owned();
    assert!(
        filters
            .lines()
            .any(|line| line.split_whitespace().nth(1) == Some("ass")),
        "{filters}"
    );
}

#[test]
#[ignore = "downloads the macOS ffmpeg and ffprobe"]
fn the_macos_builds_download_and_unpack_for_both_kinds_of_mac() {
    for arch in ["aarch64", "x86_64"] {
        let home = tempfile::tempdir().unwrap();
        let platform = Platform { os: "macos", arch };
        let tools = Tools::with(home.path().to_path_buf(), None, platform);
        tools
            .install(
                &[Tool::Ffmpeg, Tool::Ffprobe],
                &mut |_: &str, _: u64, _: Option<u64>| {},
            )
            .unwrap();
        let manifest = Manifest::load(&tools.manifest_path()).unwrap();
        for tool in [Tool::Ffmpeg, Tool::Ffprobe] {
            assert_eq!(tools.locate(tool).unwrap().origin, Origin::Managed);
            assert!(manifest.get(tool).unwrap().release.contains('_'));
        }
    }
}
