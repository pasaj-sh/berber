//! Reads stretches of `audio.wav` without loading hours of it into memory.

use std::fs::File;
use std::io::{BufReader, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

use crate::{Error, Result};

pub(crate) const SAMPLE_RATE: u32 = 16_000;

pub(crate) struct Wav {
    path: PathBuf,
    file: BufReader<File>,
    data_start: u64,
    samples: u64,
}

impl Wav {
    /// Opens a 16 kHz mono 16-bit PCM WAV file, the format the audio stage writes.
    pub fn open(path: &Path) -> Result<Self> {
        let mut file = BufReader::new(File::open(path).map_err(Error::io(path))?);
        let len = file.get_ref().metadata().map_err(Error::io(path))?.len();
        let bad = |message: &str| Error::AudioFormat {
            path: path.to_path_buf(),
            message: message.to_string(),
        };

        let mut riff = [0; 12];
        file.read_exact(&mut riff)
            .map_err(|_| bad("not a WAV file"))?;
        if &riff[0..4] != b"RIFF" || &riff[8..12] != b"WAVE" {
            return Err(bad("not a WAV file"));
        }
        let mut format_ok = false;
        loop {
            let mut header = [0; 8];
            file.read_exact(&mut header)
                .map_err(|_| bad("no audio data"))?;
            let size = u64::from(u32::from_le_bytes(header[4..8].try_into().unwrap()));
            match &header[0..4] {
                b"fmt " => {
                    let mut fmt = [0; 16];
                    file.read_exact(&mut fmt)
                        .map_err(|_| bad("truncated format chunk"))?;
                    let u16_at = |at: usize| u16::from_le_bytes([fmt[at], fmt[at + 1]]);
                    let rate = u32::from_le_bytes(fmt[4..8].try_into().unwrap());
                    format_ok =
                        u16_at(0) == 1 && u16_at(2) == 1 && rate == SAMPLE_RATE && u16_at(14) == 16;
                    file.seek_relative(size as i64 - 16 + (size % 2) as i64)
                        .map_err(Error::io(path))?;
                }
                b"data" => {
                    if !format_ok {
                        return Err(bad("expected 16 kHz mono 16-bit PCM"));
                    }
                    let data_start = file.stream_position().map_err(Error::io(path))?;
                    // ffmpeg leaves the size at its maximum when it cannot seek back to fix it.
                    let data_len = size.min(len.saturating_sub(data_start));
                    return Ok(Self {
                        path: path.to_path_buf(),
                        file,
                        data_start,
                        samples: data_len / 2,
                    });
                }
                _ => file
                    .seek_relative(size as i64 + (size % 2) as i64)
                    .map_err(Error::io(path))?,
            }
        }
    }

    pub fn duration(&self) -> f64 {
        self.samples as f64 / f64::from(SAMPLE_RATE)
    }

    /// Samples from `start` to `end` seconds as `-1.0..1.0` floats, cut to the file's length.
    pub fn read(&mut self, start: f64, end: f64) -> Result<Vec<f32>> {
        let first = seconds_to_sample(start).min(self.samples);
        let last = seconds_to_sample(end).clamp(first, self.samples);
        self.file
            .seek(SeekFrom::Start(self.data_start + first * 2))
            .map_err(Error::io(&self.path))?;
        let mut bytes = vec![0; ((last - first) * 2) as usize];
        self.file
            .read_exact(&mut bytes)
            .map_err(Error::io(&self.path))?;
        Ok(bytes
            .as_chunks::<2>()
            .0
            .iter()
            .map(|&pair| f32::from(i16::from_le_bytes(pair)) / 32768.0)
            .collect())
    }
}

fn seconds_to_sample(seconds: f64) -> u64 {
    (seconds.max(0.0) * f64::from(SAMPLE_RATE)).round() as u64
}

#[cfg(test)]
pub(crate) fn write_test_wav(path: &Path, samples: &[i16], extra_chunk: bool) {
    let mut out = Vec::new();
    let data_len = (samples.len() * 2) as u32;
    let list: &[u8] = if extra_chunk {
        b"LIST\x05\x00\x00\x00INFOx\x00"
    } else {
        b""
    };
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(4 + 24 + list.len() as u32 + 8 + data_len).to_le_bytes());
    out.extend_from_slice(b"WAVEfmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&SAMPLE_RATE.to_le_bytes());
    out.extend_from_slice(&(SAMPLE_RATE * 2).to_le_bytes());
    out.extend_from_slice(&2u16.to_le_bytes());
    out.extend_from_slice(&16u16.to_le_bytes());
    out.extend_from_slice(list);
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data_len.to_le_bytes());
    for sample in samples {
        out.extend_from_slice(&sample.to_le_bytes());
    }
    std::fs::write(path, out).unwrap();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_stretches() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("audio.wav");
        let samples: Vec<i16> = (0..48_000).map(|i| (i % 1000) as i16 * 16).collect();
        write_test_wav(&path, &samples, true);

        let mut wav = Wav::open(&path).unwrap();
        assert_eq!(wav.duration(), 3.0);
        let second = wav.read(1.0, 2.0).unwrap();
        assert_eq!(second.len(), 16_000);
        assert_eq!(second[0], f32::from(samples[16_000]) / 32768.0);
        assert_eq!(wav.read(2.5, 10.0).unwrap().len(), 8_000);
        assert!(wav.read(4.0, 5.0).unwrap().is_empty());
        assert_eq!(wav.read(0.0, 0.5).unwrap()[1], 16.0 / 32768.0);
    }

    #[test]
    fn rejects_other_formats() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("audio.wav");
        std::fs::write(&path, b"ID3 not a wav at all").unwrap();
        assert!(matches!(Wav::open(&path), Err(Error::AudioFormat { .. })));

        write_test_wav(&path, &[0; 10], false);
        let mut bytes = std::fs::read(&path).unwrap();
        bytes[24..28].copy_from_slice(&44_100u32.to_le_bytes());
        std::fs::write(&path, bytes).unwrap();
        let err = Wav::open(&path).err().unwrap();
        assert!(err.to_string().contains("16 kHz mono"), "{err}");
    }
}
