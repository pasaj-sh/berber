use std::fs::File;
use std::io::{self, Read};
use std::path::Path;
use std::time::Duration;

use serde::Deserialize;
use sha2::{Digest, Sha256};
use tempfile::NamedTempFile;
use ureq::ResponseExt;

use crate::{Error, Result};

pub(crate) const USER_AGENT: &str = concat!("berber/", env!("CARGO_PKG_VERSION"));
pub(crate) const MAX_DOWNLOAD: u64 = 1 << 30;

/// Receives download progress. `total` is `None` when the server does not send a length.
pub trait Progress {
    fn download(&mut self, file: &str, done: u64, total: Option<u64>);
}

impl<F: FnMut(&str, u64, Option<u64>)> Progress for F {
    fn download(&mut self, file: &str, done: u64, total: Option<u64>) {
        self(file, done, total)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ArchiveKind {
    TarXz,
    Zip,
}

#[derive(Debug, Deserialize)]
pub(crate) struct Release {
    pub tag_name: String,
    pub published_at: String,
    assets: Vec<Asset>,
}

#[derive(Debug, Deserialize)]
struct Asset {
    name: String,
    browser_download_url: String,
}

impl Release {
    pub fn asset_url(&self, name: &str) -> Result<&str> {
        self.assets
            .iter()
            .find(|asset| asset.name == name)
            .map(|asset| asset.browser_download_url.as_str())
            .ok_or_else(|| Error::AssetMissing {
                release: self.tag_name.clone(),
                asset: name.to_string(),
            })
    }
}

pub(crate) struct Client {
    agent: ureq::Agent,
}

impl Client {
    pub fn new() -> Self {
        let agent = ureq::Agent::config_builder()
            .user_agent(USER_AGENT)
            .timeout_connect(Some(Duration::from_secs(30)))
            .timeout_recv_response(Some(Duration::from_secs(60)))
            .build()
            .into();
        Self { agent }
    }

    fn get(&self, url: &str) -> Result<ureq::http::Response<ureq::Body>> {
        self.agent.get(url).call().map_err(http_error(url))
    }

    pub fn release(&self, url: &str) -> Result<Release> {
        self.agent
            .get(url)
            .header("Accept", "application/vnd.github+json")
            .call()
            .map_err(http_error(url))?
            .body_mut()
            .read_json()
            .map_err(http_error(url))
    }

    pub fn json<T: serde::de::DeserializeOwned>(&self, url: &str) -> Result<T> {
        self.get(url)?
            .body_mut()
            .read_json()
            .map_err(http_error(url))
    }

    /// Where `url` ends up after its redirects. Asks with GET and leaves the body unread, as
    /// not every site answers HEAD.
    pub fn resolve(&self, url: &str) -> Result<String> {
        Ok(self.get(url)?.get_uri().to_string())
    }

    pub fn checksum(&self, release: &Release, list: &str, file: &str) -> Result<String> {
        self.checksum_at(release.asset_url(list)?, file)
    }

    /// The SHA-256 of `file` from the list at `url`.
    pub fn checksum_at(&self, url: &str, file: &str) -> Result<String> {
        let sums = self
            .get(url)?
            .body_mut()
            .read_to_string()
            .map_err(http_error(url))?;
        checksum_for(&sums, file).ok_or_else(|| Error::ChecksumMissing {
            file: file.to_string(),
            list: url.rsplit('/').next().unwrap_or(url).to_string(),
        })
    }

    pub fn download(
        &self,
        url: &str,
        name: &str,
        dir: &Path,
        sha256: &str,
        limit: u64,
        progress: &mut dyn Progress,
    ) -> Result<NamedTempFile> {
        let mut response = self.get(url)?;
        let total = response.body().content_length();
        let reader = response.body_mut().with_config().limit(limit).reader();
        save_verified(reader, total, name, dir, sha256, progress)
    }
}

fn http_error(url: &str) -> impl FnOnce(ureq::Error) -> Error {
    let url = url.to_string();
    move |source| Error::Http {
        url,
        source: Box::new(source),
    }
}

/// Finds `file` in a `sha256sum`-style list (`<hex>  <name>`, optionally `*<name>`).
pub(crate) fn checksum_for(sums: &str, file: &str) -> Option<String> {
    sums.lines().find_map(|line| {
        let (hash, name) = line.trim().split_once(char::is_whitespace)?;
        let name = name.trim_start();
        let name = name.strip_prefix('*').unwrap_or(name);
        let valid = hash.len() == 64 && hash.bytes().all(|b| b.is_ascii_hexdigit());
        (valid && name == file).then(|| hash.to_ascii_lowercase())
    })
}

/// Streams `reader` into a temp file in `dir`; the file is deleted unless its SHA-256 matches.
pub(crate) fn save_verified(
    mut reader: impl Read,
    total: Option<u64>,
    name: &str,
    dir: &Path,
    sha256: &str,
    progress: &mut dyn Progress,
) -> Result<NamedTempFile> {
    let mut file = tempfile::Builder::new()
        .prefix(".download-")
        .tempfile_in(dir)
        .map_err(Error::io(dir))?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0; 256 * 1024];
    let mut done = 0;
    progress.download(name, 0, total);
    loop {
        let n = match reader.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => n,
            Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
            Err(source) => {
                return Err(Error::Download {
                    file: name.to_string(),
                    source,
                });
            }
        };
        hasher.update(&buf[..n]);
        io::Write::write_all(&mut file, &buf[..n]).map_err(Error::io(file.path()))?;
        done += n as u64;
        progress.download(name, done, total);
    }
    let actual = hex(&hasher.finalize());
    if !actual.eq_ignore_ascii_case(sha256) {
        return Err(Error::ChecksumMismatch {
            file: name.to_string(),
            expected: sha256.to_string(),
            actual,
        });
    }
    file.as_file().sync_all().map_err(Error::io(file.path()))?;
    Ok(file)
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// Pulls `bin/<name>`, or `<name>` at the top of the archive, for each of `names` out of the archive, in the same order, as temp files in `dir`.
pub(crate) fn extract(
    archive: &Path,
    kind: ArchiveKind,
    names: &[String],
    dir: &Path,
) -> Result<Vec<NamedTempFile>> {
    let file = File::open(archive).map_err(Error::io(archive))?;
    let mut found: Vec<Option<NamedTempFile>> = names.iter().map(|_| None).collect();
    let mut take = |path: &Path, entry: &mut dyn Read| -> Result<()> {
        let Some(name) = bin_name(path) else {
            return Ok(());
        };
        let Some(i) = names.iter().position(|n| n == name) else {
            return Ok(());
        };
        if found[i].is_some() {
            return Ok(());
        }
        let mut out = tempfile::Builder::new()
            .prefix(".extract-")
            .tempfile_in(dir)
            .map_err(Error::io(dir))?;
        io::copy(entry, &mut out).map_err(archive_error(archive))?;
        out.as_file().sync_all().map_err(Error::io(out.path()))?;
        found[i] = Some(out);
        Ok(())
    };

    match kind {
        ArchiveKind::TarXz => {
            let mut tar = tar::Archive::new(xz2::read::XzDecoder::new(io::BufReader::new(file)));
            for entry in tar.entries().map_err(archive_error(archive))? {
                let mut entry = entry.map_err(archive_error(archive))?;
                if !entry.header().entry_type().is_file() {
                    continue;
                }
                let path = entry.path().map_err(archive_error(archive))?.into_owned();
                take(&path, &mut entry)?;
            }
        }
        ArchiveKind::Zip => {
            let mut zip = zip::ZipArchive::new(file).map_err(archive_error(archive))?;
            for i in 0..zip.len() {
                let mut entry = zip.by_index(i).map_err(archive_error(archive))?;
                if !entry.is_file() {
                    continue;
                }
                let Some(path) = entry.enclosed_name() else {
                    continue;
                };
                take(&path, &mut entry)?;
            }
        }
    }

    names
        .iter()
        .zip(found)
        .map(|(name, file)| {
            file.ok_or_else(|| Error::Archive {
                archive: display_name(archive),
                message: format!("no bin/{name} inside"),
            })
        })
        .collect()
}

fn bin_name(path: &Path) -> Option<&str> {
    let mut parts = path.components().rev();
    let name = parts.next()?.as_os_str().to_str()?;
    parts
        .next()
        .is_none_or(|dir| dir.as_os_str() == "bin")
        .then_some(name)
}

fn display_name(path: &Path) -> String {
    path.file_name()
        .unwrap_or(path.as_os_str())
        .to_string_lossy()
        .into_owned()
}

fn archive_error<E: std::fmt::Display>(archive: &Path) -> impl FnOnce(E) -> Error {
    let archive = display_name(archive);
    move |err| Error::Archive {
        archive,
        message: err.to_string(),
    }
}

/// Moves a verified file over `dest` in one rename.
pub(crate) fn install_file(file: NamedTempFile, dest: &Path) -> Result<()> {
    file.persist(dest)
        .map_err(|err| Error::io(dest)(err.error))?;
    Ok(())
}

/// Marks a verified file executable and moves it over `dest` in one rename.
pub(crate) fn install_executable(file: NamedTempFile, dest: &Path) -> Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        file.as_file()
            .set_permissions(std::fs::Permissions::from_mode(0o755))
            .map_err(Error::io(file.path()))?;
    }
    install_file(file, dest)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    const YTDLP_SUMS: &str = "\
64dc23fcd1838b1c085d20b4e60c63add7d8847f93348f58f28dc91ddf9a07cf  yt-dlp
4ecf269cf8d492df9a1e5c8b52658a2b531bb18cb7739045229707fa3d8c76b6  yt-dlp.exe
8376e3b29d340851a8e17fe1d061dc78c9e9ff137f0e3bc21581105039acec25  yt-dlp.tar.gz
57fb976d662123be366065e364f0f4a8924007c2988c7b1ca3b309201333cc7a  yt-dlp_linux
";

    const FFMPEG_SUMS: &str = "\
1c68436698f354efd750c07e303c34d3c6314f7d32c2b89c12fd8ef7a3cf6b92  ffmpeg-master-latest-win64-lgpl.zip
0ac4afc106a52b9485bea9e09a000046c4e927fa027120a40cfcfe62ef13ea23  ffmpeg-master-latest-linux64-lgpl.tar.xz
7e31fcb6a536d2b65e29e5843cb007c2fa55b6d099c29284b77b0e91acdd708e  ffmpeg-master-latest-linux64-lgpl-shared.tar.xz
";

    fn no_progress() -> impl FnMut(&str, u64, Option<u64>) {
        |_, _, _| {}
    }

    fn sha256_hex(data: &[u8]) -> String {
        hex(&Sha256::digest(data))
    }

    #[test]
    fn ytdlp_sums() {
        assert_eq!(
            checksum_for(YTDLP_SUMS, "yt-dlp_linux").as_deref(),
            Some("57fb976d662123be366065e364f0f4a8924007c2988c7b1ca3b309201333cc7a")
        );
        assert_eq!(
            checksum_for(YTDLP_SUMS, "yt-dlp").as_deref(),
            Some("64dc23fcd1838b1c085d20b4e60c63add7d8847f93348f58f28dc91ddf9a07cf")
        );
        assert_eq!(checksum_for(YTDLP_SUMS, "yt-dlp_macos"), None);
    }

    #[test]
    fn ffmpeg_sums() {
        assert_eq!(
            checksum_for(FFMPEG_SUMS, "ffmpeg-master-latest-linux64-lgpl.tar.xz").as_deref(),
            Some("0ac4afc106a52b9485bea9e09a000046c4e927fa027120a40cfcfe62ef13ea23")
        );
        assert_eq!(
            checksum_for(FFMPEG_SUMS, "ffmpeg-master-latest-win64-lgpl.zip").as_deref(),
            Some("1c68436698f354efd750c07e303c34d3c6314f7d32c2b89c12fd8ef7a3cf6b92")
        );
        assert_eq!(
            checksum_for(FFMPEG_SUMS, "ffmpeg-master-latest-linux64"),
            None
        );
    }

    #[test]
    fn sums_edge_cases() {
        let upper = format!("{}  *file.bin\r\n", "AB".repeat(32));
        assert_eq!(checksum_for(&upper, "file.bin"), Some("ab".repeat(32)));
        assert_eq!(checksum_for("deadbeef  file.bin\n", "file.bin"), None);
        assert_eq!(
            checksum_for(&format!("{}  file.bin", "zz".repeat(32)), "file.bin"),
            None
        );
        assert_eq!(checksum_for("", "file.bin"), None);
    }

    #[test]
    fn verified_download_is_kept() {
        let dir = tempfile::tempdir().unwrap();
        let data = b"#!/bin/sh\necho 2026.12.12\n".repeat(20_000);
        let mut calls = Vec::new();
        let mut progress = |_: &str, done: u64, total: Option<u64>| calls.push((done, total));
        let total = Some(data.len() as u64);
        let file = save_verified(
            &data[..],
            total,
            "yt-dlp_linux",
            dir.path(),
            &sha256_hex(&data).to_uppercase(),
            &mut progress,
        )
        .unwrap();
        assert_eq!(std::fs::read(file.path()).unwrap(), data);
        assert_eq!(calls.first(), Some(&(0, total)));
        assert_eq!(calls.last(), Some(&(data.len() as u64, total)));
        assert!(calls.len() > 2);
    }

    #[test]
    fn checksum_mismatch_deletes_the_download() {
        let dir = tempfile::tempdir().unwrap();
        let wrong = sha256_hex(b"something else");
        let err = save_verified(
            &b"tampered"[..],
            None,
            "yt-dlp_linux",
            dir.path(),
            &wrong,
            &mut no_progress(),
        )
        .unwrap_err();
        match &err {
            Error::ChecksumMismatch {
                file,
                expected,
                actual,
            } => {
                assert_eq!(file, "yt-dlp_linux");
                assert_eq!(expected, &wrong);
                assert_eq!(actual, &sha256_hex(b"tampered"));
            }
            other => panic!("unexpected error: {other}"),
        }
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
    }

    fn names(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn extracts_from_tar_xz() {
        let dir = tempfile::tempdir().unwrap();
        let archive = dir.path().join("ffmpeg.tar.xz");
        let mut tar = tar::Builder::new(xz2::write::XzEncoder::new(
            File::create(&archive).unwrap(),
            1,
        ));
        for (path, body) in [
            ("ffmpeg-master/LICENSE.txt", "lgpl"),
            ("ffmpeg-master/bin/ffplay", "ffplay"),
            ("ffmpeg-master/bin/ffprobe", "ffprobe"),
            ("ffmpeg-master/bin/ffmpeg", "ffmpeg"),
            ("ffmpeg-master/doc/bin/ffmpeg", "not this one"),
        ] {
            let mut header = tar::Header::new_gnu();
            header.set_size(body.len() as u64);
            header.set_mode(0o644);
            header.set_cksum();
            tar.append_data(&mut header, path, body.as_bytes()).unwrap();
        }
        tar.into_inner().unwrap().finish().unwrap();

        let out = dir.path().join("out");
        std::fs::create_dir(&out).unwrap();
        let files = extract(
            &archive,
            ArchiveKind::TarXz,
            &names(&["ffmpeg", "ffprobe"]),
            &out,
        )
        .unwrap();
        let bodies: Vec<String> = files
            .iter()
            .map(|f| std::fs::read_to_string(f.path()).unwrap())
            .collect();
        assert_eq!(bodies, ["ffmpeg", "ffprobe"]);

        let err = extract(&archive, ArchiveKind::TarXz, &names(&["ffserver"]), &out).unwrap_err();
        assert!(err.to_string().contains("no bin/ffserver"), "{err}");
    }

    #[test]
    fn extracts_from_zip() {
        let dir = tempfile::tempdir().unwrap();
        let archive = dir.path().join("ffmpeg.zip");
        let mut zip = zip::ZipWriter::new(File::create(&archive).unwrap());
        let options = zip::write::SimpleFileOptions::default();
        for (path, body) in [
            ("ffmpeg-master/bin/", ""),
            ("ffmpeg-master/bin/ffprobe.exe", "ffprobe"),
            ("ffmpeg-master/bin/ffmpeg.exe", "ffmpeg"),
        ] {
            if path.ends_with('/') {
                zip.add_directory(path, options).unwrap();
            } else {
                zip.start_file(path, options).unwrap();
                zip.write_all(body.as_bytes()).unwrap();
            }
        }
        zip.finish().unwrap();

        let files = extract(
            &archive,
            ArchiveKind::Zip,
            &names(&["ffprobe.exe", "ffmpeg.exe"]),
            dir.path(),
        )
        .unwrap();
        assert_eq!(std::fs::read_to_string(files[0].path()).unwrap(), "ffprobe");
        assert_eq!(std::fs::read_to_string(files[1].path()).unwrap(), "ffmpeg");
    }

    #[test]
    fn extracts_a_tool_at_the_top_of_a_zip() {
        let dir = tempfile::tempdir().unwrap();
        let archive = dir.path().join("ffmpeg.zip");
        let mut zip = zip::ZipWriter::new(File::create(&archive).unwrap());
        zip.start_file("ffmpeg", zip::write::SimpleFileOptions::default())
            .unwrap();
        zip.write_all(b"ffmpeg").unwrap();
        zip.finish().unwrap();
        let files = extract(&archive, ArchiveKind::Zip, &names(&["ffmpeg"]), dir.path()).unwrap();
        assert_eq!(std::fs::read_to_string(files[0].path()).unwrap(), "ffmpeg");
    }

    #[test]
    fn corrupt_archive_is_an_error() {
        let dir = tempfile::tempdir().unwrap();
        let archive = dir.path().join("broken.zip");
        std::fs::write(&archive, b"not a zip").unwrap();
        let err = extract(&archive, ArchiveKind::Zip, &names(&["ffmpeg"]), dir.path()).unwrap_err();
        assert!(matches!(err, Error::Archive { .. }), "{err}");
    }
}
