//! The external programs berber runs: ffmpeg, ffprobe and yt-dlp.

use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use serde::{Deserialize, Serialize};

use crate::{Error, Paths, Result};

pub(crate) mod download;

pub use download::Progress;
use download::{ArchiveKind, Client, Release};

const YTDLP_RELEASE: &str = "https://api.github.com/repos/yt-dlp/yt-dlp/releases/latest";
const YTDLP_SUMS: &str = "SHA2-256SUMS";
const FFMPEG_RELEASE: &str =
    "https://api.github.com/repos/FFmpeg-Builds/FFmpeg-Builds/releases/tags/latest";
const FFMPEG_SUMS: &str = "checksums.sha256";
/// FFmpeg-Builds has none for macOS. These are signed, and have libass, which Homebrew's lack.
const FFMPEG_MACOS: &str = "https://ffmpeg.martin-riedl.de/redirect/latest/macos";
const MANIFEST: &str = "tools.toml";

text_enum! {
    pub enum Tool {
        Ffmpeg => "ffmpeg",
        Ffprobe => "ffprobe",
        YtDlp => "yt-dlp",
    }
}

text_enum! {
    pub enum Origin {
        Managed => "managed",
        System => "system",
    }
}

impl Tool {
    pub const ALL: [Tool; 3] = [Tool::Ffmpeg, Tool::Ffprobe, Tool::YtDlp];

    pub fn file_name(self, platform: Platform) -> String {
        if platform.os == "windows" {
            format!("{self}.exe")
        } else {
            self.to_string()
        }
    }

    fn version_arg(self) -> &'static str {
        match self {
            Tool::YtDlp => "--version",
            Tool::Ffmpeg | Tool::Ffprobe => "-version",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Platform {
    pub os: &'static str,
    pub arch: &'static str,
}

impl Platform {
    pub fn current() -> Self {
        Self {
            os: std::env::consts::OS,
            arch: std::env::consts::ARCH,
        }
    }

    fn unsupported(self, tool: &'static str) -> Error {
        Error::UnsupportedPlatform {
            tool,
            os: self.os,
            arch: self.arch,
        }
    }
}

pub fn ytdlp_asset(platform: Platform) -> Result<&'static str> {
    match (platform.os, platform.arch) {
        ("linux", "x86_64") => Ok("yt-dlp_linux"),
        ("linux", "aarch64") => Ok("yt-dlp_linux_aarch64"),
        ("macos", "x86_64" | "aarch64") => Ok("yt-dlp_macos"),
        ("windows", "x86_64") => Ok("yt-dlp.exe"),
        _ => Err(platform.unsupported("yt-dlp")),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FfmpegAsset {
    pub name: &'static str,
    kind: ArchiveKind,
}

pub fn ffmpeg_asset(platform: Platform) -> Result<FfmpegAsset> {
    let (name, kind) = match (platform.os, platform.arch) {
        ("linux", "x86_64") => (
            "ffmpeg-master-latest-linux64-lgpl.tar.xz",
            ArchiveKind::TarXz,
        ),
        ("linux", "aarch64") => (
            "ffmpeg-master-latest-linuxarm64-lgpl.tar.xz",
            ArchiveKind::TarXz,
        ),
        ("windows", "x86_64") => ("ffmpeg-master-latest-win64-lgpl.zip", ArchiveKind::Zip),
        _ => return Err(platform.unsupported("ffmpeg")),
    };
    Ok(FfmpegAsset { name, kind })
}

/// Where macOS builds of `tool` redirect to the newest one, as a zip of that tool alone.
fn ffmpeg_macos_url(tool: Tool, arch: &str) -> Result<String> {
    let arch = match arch {
        "aarch64" => "arm64",
        "x86_64" => "amd64",
        _ => {
            return Err(Platform {
                os: "macos",
                arch: std::env::consts::ARCH,
            }
            .unsupported("ffmpeg"));
        }
    };
    Ok(format!("{FFMPEG_MACOS}/{arch}/release/{tool}.zip"))
}

/// An archive to download ffmpeg, ffprobe or both from.
struct FfmpegBuild {
    url: String,
    asset: String,
    sha256: String,
    release: String,
    kind: ArchiveKind,
    tools: Vec<Tool>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Located {
    pub path: PathBuf,
    pub origin: Origin,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolStatus {
    pub tool: Tool,
    pub located: Option<Located>,
    pub version: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UpdateOutcome {
    Missing,
    System(PathBuf),
    UpToDate(Option<String>),
    Updated {
        from: Option<String>,
        to: Option<String>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Update {
    pub tool: Tool,
    pub outcome: UpdateOutcome,
}

pub struct Tools {
    dir: PathBuf,
    search_path: Option<OsString>,
    platform: Platform,
    self_install: bool,
}

impl Tools {
    pub fn new(paths: &Paths) -> Result<Self> {
        Ok(Self::with(
            paths.tools_dir()?,
            std::env::var_os("PATH"),
            Platform::current(),
        ))
    }

    pub fn with(dir: PathBuf, search_path: Option<OsString>, platform: Platform) -> Self {
        Self {
            dir,
            search_path,
            platform,
            self_install: false,
        }
    }

    /// Has the pipeline download missing tools itself instead of failing, for when there is
    /// no one at a terminal to do it.
    pub fn self_installing(mut self) -> Self {
        self.self_install = true;
        self
    }

    pub(crate) fn installs_itself(&self) -> bool {
        self.self_install
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    pub fn manifest_path(&self) -> PathBuf {
        self.dir.join(MANIFEST)
    }

    pub fn locate(&self, tool: Tool) -> Option<Located> {
        let managed = self.managed_path(tool);
        if managed.is_file() {
            return Some(Located {
                path: managed,
                origin: Origin::Managed,
            });
        }
        let path = which::which_in(tool.as_str(), self.search_path.as_deref(), &self.dir).ok()?;
        Some(Located {
            path,
            origin: Origin::System,
        })
    }

    pub fn status(&self) -> Vec<ToolStatus> {
        Tool::ALL
            .into_iter()
            .map(|tool| {
                let located = self.locate(tool);
                let version = located.as_ref().and_then(|l| version(tool, &l.path));
                ToolStatus {
                    tool,
                    located,
                    version,
                }
            })
            .collect()
    }

    /// The tools berber has to download: ones that are nowhere, and an ffmpeg on PATH that
    /// was built without what captions need.
    pub fn missing(&self) -> Vec<Tool> {
        Tool::ALL
            .into_iter()
            .filter(|&tool| match self.locate(tool) {
                None => true,
                Some(Located {
                    path,
                    origin: Origin::System,
                }) => tool == Tool::Ffmpeg && !draws_captions(&path),
                Some(_) => false,
            })
            .collect()
    }

    /// Downloads the given tools into the tools dir, replacing any managed copies.
    pub fn install(&self, tools: &[Tool], progress: &mut dyn Progress) -> Result<()> {
        let client = Client::new();
        if tools.contains(&Tool::YtDlp) {
            let release = client.release(YTDLP_RELEASE)?;
            self.install_ytdlp(&client, &release, progress)?;
        }
        let ffmpeg: Vec<Tool> = tools
            .iter()
            .copied()
            .filter(|&tool| tool != Tool::YtDlp)
            .collect();
        for build in self.ffmpeg_builds(&client, &ffmpeg)? {
            self.install_ffmpeg(&client, &build, progress)?;
        }
        Ok(())
    }

    pub fn install_missing(&self, progress: &mut dyn Progress) -> Result<Vec<Tool>> {
        let missing = self.missing();
        if !missing.is_empty() {
            self.install(&missing, progress)?;
        }
        Ok(missing)
    }

    /// Re-downloads managed tools that have a newer release. Tools found on PATH are never touched.
    pub fn update(&self, progress: &mut dyn Progress) -> Result<Vec<Update>> {
        let manifest = Manifest::load(&self.manifest_path())?;
        let mut outcomes = Vec::new();
        let mut managed = Vec::new();
        for tool in Tool::ALL {
            match self.locate(tool) {
                None => outcomes.push((tool, UpdateOutcome::Missing)),
                Some(Located {
                    path,
                    origin: Origin::System,
                }) => outcomes.push((tool, UpdateOutcome::System(path))),
                Some(Located { path, .. }) => managed.push((tool, version(tool, &path))),
            }
        }

        let client = Client::new();
        let mut stale = Vec::new();
        if managed.iter().any(|(tool, _)| *tool == Tool::YtDlp) {
            let release = client.release(YTDLP_RELEASE)?;
            let installed = manifest.get(Tool::YtDlp).map(|e| e.release.as_str());
            let current = managed.iter().find(|(tool, _)| *tool == Tool::YtDlp);
            let running = current.and_then(|(_, v)| v.as_deref());
            if installed.or(running) != Some(release.tag_name.as_str()) {
                self.install_ytdlp(&client, &release, progress)?;
                stale.push(Tool::YtDlp);
            }
        }
        let ffmpeg: Vec<Tool> = managed
            .iter()
            .map(|(tool, _)| *tool)
            .filter(|&tool| tool != Tool::YtDlp)
            .collect();
        for build in self.ffmpeg_builds(&client, &ffmpeg)? {
            let changed = build
                .tools
                .iter()
                .any(|&tool| manifest.get(tool).is_none_or(|e| e.sha256 != build.sha256));
            if changed {
                self.install_ffmpeg(&client, &build, progress)?;
                stale.extend(build.tools);
            }
        }

        for (tool, before) in managed {
            let outcome = if stale.contains(&tool) {
                UpdateOutcome::Updated {
                    from: before,
                    to: version(tool, &self.managed_path(tool)),
                }
            } else {
                UpdateOutcome::UpToDate(before)
            };
            outcomes.push((tool, outcome));
        }
        outcomes.sort_by_key(|(tool, _)| Tool::ALL.iter().position(|t| t == tool));
        Ok(outcomes
            .into_iter()
            .map(|(tool, outcome)| Update { tool, outcome })
            .collect())
    }

    fn managed_path(&self, tool: Tool) -> PathBuf {
        self.dir.join(tool.file_name(self.platform))
    }

    fn install_ytdlp(
        &self,
        client: &Client,
        release: &Release,
        progress: &mut dyn Progress,
    ) -> Result<()> {
        let asset = ytdlp_asset(self.platform)?;
        let sha256 = client.checksum(release, YTDLP_SUMS, asset)?;
        let file = client.download(
            release.asset_url(asset)?,
            asset,
            &self.dir,
            &sha256,
            download::MAX_DOWNLOAD,
            progress,
        )?;
        download::install_executable(file, &self.managed_path(Tool::YtDlp))?;
        self.record(Tool::YtDlp, &release.tag_name, asset, &sha256)
    }

    /// What to download to get `tools`, which are ffmpeg, ffprobe or both.
    fn ffmpeg_builds(&self, client: &Client, tools: &[Tool]) -> Result<Vec<FfmpegBuild>> {
        if tools.is_empty() {
            return Ok(Vec::new());
        }
        if self.platform.os == "macos" {
            return tools
                .iter()
                .map(|&tool| {
                    let url = client.resolve(&ffmpeg_macos_url(tool, self.platform.arch)?)?;
                    let asset = format!("{tool}.zip");
                    let release = url.rsplit('/').nth(1).unwrap_or_default().to_string();
                    Ok(FfmpegBuild {
                        sha256: client.checksum_at(&format!("{url}.sha256"), &asset)?,
                        url,
                        asset,
                        release,
                        kind: ArchiveKind::Zip,
                        tools: vec![tool],
                    })
                })
                .collect();
        }
        let asset = ffmpeg_asset(self.platform)?;
        let release = client.release(FFMPEG_RELEASE)?;
        Ok(vec![FfmpegBuild {
            url: release.asset_url(asset.name)?.to_string(),
            asset: asset.name.to_string(),
            sha256: client.checksum(&release, FFMPEG_SUMS, asset.name)?,
            release: release.published_at,
            kind: asset.kind,
            tools: tools.to_vec(),
        }])
    }

    fn install_ffmpeg(
        &self,
        client: &Client,
        build: &FfmpegBuild,
        progress: &mut dyn Progress,
    ) -> Result<()> {
        let archive = client.download(
            &build.url,
            &build.asset,
            &self.dir,
            &build.sha256,
            download::MAX_DOWNLOAD,
            progress,
        )?;
        let wanted: Vec<String> = build
            .tools
            .iter()
            .map(|tool| tool.file_name(self.platform))
            .collect();
        let extracted = download::extract(archive.path(), build.kind, &wanted, &self.dir)?;
        drop(archive);
        for (tool, file) in build.tools.iter().zip(extracted) {
            download::install_executable(file, &self.managed_path(*tool))?;
            self.record(*tool, &build.release, &build.asset, &build.sha256)?;
        }
        Ok(())
    }

    fn record(&self, tool: Tool, release: &str, asset: &str, sha256: &str) -> Result<()> {
        let path = self.manifest_path();
        let mut manifest = Manifest::load(&path)?;
        manifest.record(ManifestEntry {
            tool,
            release: release.to_string(),
            asset: asset.to_string(),
            sha256: sha256.to_string(),
            installed_at: format!("{:.0}", jiff::Timestamp::now()),
        });
        manifest.save(&path)
    }
}

/// Keeps a console tool from opening a console window of its own when berber has none.
pub fn no_window(command: &mut Command) -> &mut Command {
    #[cfg(windows)]
    std::os::windows::process::CommandExt::creation_flags(command, CREATE_NO_WINDOW);
    command
}

#[cfg(windows)]
pub(crate) const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// Whether an ffmpeg has the `ass` filter, which captions are drawn with; not every build does.
fn draws_captions(ffmpeg: &Path) -> bool {
    no_window(&mut Command::new(ffmpeg))
        .args(["-hide_banner", "-filters"])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .is_ok_and(|output| lists_ass_filter(&String::from_utf8_lossy(&output.stdout)))
}

fn lists_ass_filter(filters: &str) -> bool {
    filters
        .lines()
        .any(|line| line.split_whitespace().nth(1) == Some("ass"))
}

pub fn version(tool: Tool, path: &Path) -> Option<String> {
    let output = no_window(&mut Command::new(path))
        .arg(tool.version_arg())
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    parse_version(tool, &String::from_utf8_lossy(&output.stdout))
}

fn parse_version(tool: Tool, output: &str) -> Option<String> {
    let line = output.lines().next()?.trim();
    match tool {
        Tool::YtDlp => (!line.is_empty()).then(|| line.to_string()),
        Tool::Ffmpeg | Tool::Ffprobe => {
            let mut words = line.split_whitespace();
            words.find(|word| *word == "version")?;
            words.next().map(str::to_string)
        }
    }
}

/// What berber downloaded into the tools dir, so `update` can tell whether a newer release exists.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Manifest {
    #[serde(default, rename = "tool")]
    pub tools: Vec<ManifestEntry>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ManifestEntry {
    pub tool: Tool,
    /// The release tag for yt-dlp; the release's publish time for ffmpeg, whose tag is always `latest`.
    pub release: String,
    pub asset: String,
    pub sha256: String,
    pub installed_at: String,
}

impl Manifest {
    pub fn load(path: &Path) -> Result<Self> {
        let text = match fs::read_to_string(path) {
            Ok(text) => text,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(Self::default()),
            Err(err) => return Err(Error::io(path)(err)),
        };
        toml::from_str(&text).map_err(|source| Error::ManifestParse {
            path: path.to_path_buf(),
            source,
        })
    }

    pub fn save(&self, path: &Path) -> Result<()> {
        let dir = path.parent().unwrap_or(Path::new("."));
        let mut file = tempfile::NamedTempFile::new_in(dir).map_err(Error::io(dir))?;
        std::io::Write::write_all(&mut file, toml::to_string(self)?.as_bytes())
            .map_err(Error::io(file.path()))?;
        file.persist(path)
            .map_err(|err| Error::io(path)(err.error))?;
        Ok(())
    }

    pub fn get(&self, tool: Tool) -> Option<&ManifestEntry> {
        self.tools.iter().find(|entry| entry.tool == tool)
    }

    pub fn record(&mut self, entry: ManifestEntry) {
        self.tools.retain(|e| e.tool != entry.tool);
        self.tools.push(entry);
        self.tools
            .sort_by_key(|e| Tool::ALL.iter().position(|t| *t == e.tool));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LINUX_X64: Platform = Platform {
        os: "linux",
        arch: "x86_64",
    };

    fn platform(os: &'static str, arch: &'static str) -> Platform {
        Platform { os, arch }
    }

    #[test]
    fn ytdlp_assets() {
        let cases = [
            ("linux", "x86_64", "yt-dlp_linux"),
            ("linux", "aarch64", "yt-dlp_linux_aarch64"),
            ("macos", "x86_64", "yt-dlp_macos"),
            ("macos", "aarch64", "yt-dlp_macos"),
            ("windows", "x86_64", "yt-dlp.exe"),
        ];
        for (os, arch, asset) in cases {
            assert_eq!(
                ytdlp_asset(platform(os, arch)).unwrap(),
                asset,
                "{os}/{arch}"
            );
        }
        for (os, arch) in [
            ("windows", "aarch64"),
            ("linux", "arm"),
            ("freebsd", "x86_64"),
        ] {
            let err = ytdlp_asset(platform(os, arch)).unwrap_err();
            assert!(matches!(
                err,
                Error::UnsupportedPlatform { tool: "yt-dlp", .. }
            ));
            assert!(err.to_string().contains(&format!("{os}/{arch}")), "{err}");
        }
    }

    #[test]
    fn ffmpeg_assets() {
        let cases = [
            (
                "linux",
                "x86_64",
                "ffmpeg-master-latest-linux64-lgpl.tar.xz",
                ArchiveKind::TarXz,
            ),
            (
                "linux",
                "aarch64",
                "ffmpeg-master-latest-linuxarm64-lgpl.tar.xz",
                ArchiveKind::TarXz,
            ),
            (
                "windows",
                "x86_64",
                "ffmpeg-master-latest-win64-lgpl.zip",
                ArchiveKind::Zip,
            ),
        ];
        for (os, arch, name, kind) in cases {
            assert_eq!(
                ffmpeg_asset(platform(os, arch)).unwrap(),
                FfmpegAsset { name, kind },
                "{os}/{arch}"
            );
        }
        assert_eq!(
            ffmpeg_macos_url(Tool::Ffmpeg, "aarch64").unwrap(),
            "https://ffmpeg.martin-riedl.de/redirect/latest/macos/arm64/release/ffmpeg.zip"
        );
        assert_eq!(
            ffmpeg_macos_url(Tool::Ffprobe, "x86_64").unwrap(),
            "https://ffmpeg.martin-riedl.de/redirect/latest/macos/amd64/release/ffprobe.zip"
        );
        for (os, arch) in [
            ("windows", "aarch64"),
            ("linux", "riscv64"),
            ("freebsd", "x86_64"),
        ] {
            assert!(matches!(
                ffmpeg_asset(platform(os, arch)),
                Err(Error::UnsupportedPlatform { tool: "ffmpeg", .. })
            ));
        }
    }

    #[test]
    fn finds_the_ass_filter() {
        let with = " T.. asetrate          A->A       Change the sample rate\n \
                    .. ass               V->V       Render ASS subtitles.\n";
        assert!(lists_ass_filter(with));
        assert!(!lists_ass_filter(
            " ... asettb            A->A       Set timebase for the ass output link.\n"
        ));
        assert!(!lists_ass_filter(""));
    }

    #[test]
    fn file_names() {
        assert_eq!(Tool::YtDlp.file_name(LINUX_X64), "yt-dlp");
        assert_eq!(
            Tool::Ffprobe.file_name(platform("windows", "x86_64")),
            "ffprobe.exe"
        );
        assert_eq!(
            Tool::Ffmpeg.file_name(platform("macos", "aarch64")),
            "ffmpeg"
        );
    }

    #[test]
    fn versions() {
        let ffmpeg =
            "ffmpeg version n9.1 Copyright (c) 2000-2026 the FFmpeg developers\nbuilt with gcc\n";
        assert_eq!(parse_version(Tool::Ffmpeg, ffmpeg).as_deref(), Some("n9.1"));
        let ffprobe = "ffprobe version N-122345-g0123abcd-20261220 Copyright (c) 2007-2026\n";
        assert_eq!(
            parse_version(Tool::Ffprobe, ffprobe).as_deref(),
            Some("N-122345-g0123abcd-20261220")
        );
        assert_eq!(
            parse_version(Tool::YtDlp, "2026.12.12\n").as_deref(),
            Some("2026.12.12")
        );
        assert_eq!(parse_version(Tool::YtDlp, ""), None);
        assert_eq!(parse_version(Tool::Ffmpeg, "something else\n"), None);
    }

    #[test]
    fn manifest_roundtrip() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(MANIFEST);
        assert_eq!(Manifest::load(&path).unwrap(), Manifest::default());

        let entry = |tool, release: &str, sha: &str| ManifestEntry {
            tool,
            release: release.to_string(),
            asset: "asset".to_string(),
            sha256: sha.to_string(),
            installed_at: "2026-12-20T14:00:00Z".to_string(),
        };
        let mut manifest = Manifest::default();
        manifest.record(entry(Tool::YtDlp, "2026.12.01", "aa"));
        manifest.record(entry(Tool::Ffmpeg, "2026-12-20T13:59:08Z", "bb"));
        manifest.record(entry(Tool::YtDlp, "2026.12.12", "cc"));
        manifest.save(&path).unwrap();

        let text = fs::read_to_string(&path).unwrap();
        assert!(text.contains("[[tool]]"), "{text}");
        assert!(text.contains("tool = \"yt-dlp\""), "{text}");

        let loaded = Manifest::load(&path).unwrap();
        assert_eq!(loaded, manifest);
        assert_eq!(loaded.tools.len(), 2);
        assert_eq!(loaded.tools[0].tool, Tool::Ffmpeg);
        assert_eq!(loaded.get(Tool::YtDlp).unwrap().release, "2026.12.12");
        assert_eq!(loaded.get(Tool::Ffprobe), None);

        fs::write(&path, "[[tool]]\ntool = \"vlc\"\n").unwrap();
        assert!(matches!(
            Manifest::load(&path),
            Err(Error::ManifestParse { .. })
        ));
    }

    #[cfg(unix)]
    fn fake_executable(path: &Path) {
        fake_script(path, "");
    }

    #[cfg(unix)]
    fn fake_script(path: &Path, body: &str) {
        use std::os::unix::fs::PermissionsExt;
        fs::write(path, format!("#!/bin/sh\n{body}\n")).unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn locate_prefers_managed_over_path() {
        let root = tempfile::tempdir().unwrap();
        let managed = root.path().join("tools");
        let system = root.path().join("bin");
        fs::create_dir_all(&managed).unwrap();
        fs::create_dir_all(&system).unwrap();
        fake_executable(&managed.join("yt-dlp"));
        fake_executable(&system.join("yt-dlp"));
        fake_executable(&system.join("ffmpeg"));

        let tools = Tools::with(managed.clone(), Some(system.clone().into()), LINUX_X64);
        assert_eq!(
            tools.locate(Tool::YtDlp),
            Some(Located {
                path: managed.join("yt-dlp"),
                origin: Origin::Managed
            })
        );
        assert_eq!(
            tools.locate(Tool::Ffmpeg),
            Some(Located {
                path: system.join("ffmpeg"),
                origin: Origin::System
            })
        );
        assert_eq!(tools.locate(Tool::Ffprobe), None);
        assert_eq!(
            tools.missing(),
            vec![Tool::Ffmpeg, Tool::Ffprobe],
            "an ffmpeg that cannot draw captions does not count"
        );
        fake_script(
            &system.join("ffmpeg"),
            "echo ' .. ass               V->V       Render ASS subtitles.'",
        );
        assert_eq!(tools.missing(), vec![Tool::Ffprobe]);

        let nowhere = Tools::with(root.path().join("empty"), None, LINUX_X64);
        assert_eq!(nowhere.missing(), Tool::ALL.to_vec());
    }
}
