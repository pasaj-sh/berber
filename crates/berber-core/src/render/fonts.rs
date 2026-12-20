//! The fonts shorts are set in, built into berber so every system renders the same picture.
//! Both are under the SIL Open Font License; the license texts sit next to the files in
//! `assets/fonts`.

use std::fs;
use std::path::Path;

use crate::{Error, Result};

pub struct FontFile {
    pub file: &'static str,
    pub bytes: &'static [u8],
}

pub const INTER_REGULAR: FontFile = FontFile {
    file: "Inter-Regular.ttf",
    bytes: include_bytes!("../../assets/fonts/Inter-Regular.ttf"),
};

pub const INTER_EXTRA_BOLD: FontFile = FontFile {
    file: "Inter-ExtraBold.ttf",
    bytes: include_bytes!("../../assets/fonts/Inter-ExtraBold.ttf"),
};

pub const BRICOLAGE_EXTRA_BOLD: FontFile = FontFile {
    file: "BricolageGrotesque-ExtraBold.ttf",
    bytes: include_bytes!("../../assets/fonts/BricolageGrotesque-ExtraBold.ttf"),
};

pub const ALL: [&FontFile; 3] = [&INTER_REGULAR, &INTER_EXTRA_BOLD, &BRICOLAGE_EXTRA_BOLD];

/// Writes the fonts into `dir` for libass, unless they are there already.
pub fn install(dir: &Path) -> Result<()> {
    for font in ALL {
        let path = dir.join(font.file);
        let same = fs::metadata(&path).is_ok_and(|meta| meta.len() == font.bytes.len() as u64);
        if !same {
            let mut file = tempfile::NamedTempFile::new_in(dir).map_err(Error::io(dir))?;
            std::io::Write::write_all(&mut file, font.bytes).map_err(Error::io(file.path()))?;
            file.persist(&path)
                .map_err(|err| Error::io(&path)(err.error))?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fonts_are_written_once() {
        let dir = tempfile::tempdir().unwrap();
        install(dir.path()).unwrap();
        for font in ALL {
            assert_eq!(fs::read(dir.path().join(font.file)).unwrap(), font.bytes);
            assert!(
                ab_glyph::FontRef::try_from_slice(font.bytes).is_ok(),
                "{}",
                font.file
            );
        }
        let path = dir.path().join(INTER_REGULAR.file);
        fs::write(&path, b"broken").unwrap();
        install(dir.path()).unwrap();
        assert_eq!(fs::read(&path).unwrap(), INTER_REGULAR.bytes);
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), ALL.len());
    }
}
