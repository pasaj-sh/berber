use std::process::Command;

use berber_core::tools::{Manifest, Origin};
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
