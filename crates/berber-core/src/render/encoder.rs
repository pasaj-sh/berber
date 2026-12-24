//! Choosing the H.264 encoder. The ffmpeg berber downloads is an LGPL build without x264 on
//! Linux and Windows, and a GPL build with it on macOS; what else it has depends on the system
//! and its graphics hardware, so encoders are tried best first until one works.

use std::process::{Command, Output};

use crate::Result;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Encoder {
    pub name: &'static str,
    /// Output options after `-c:v <name>`.
    pub args: &'static [&'static str],
    /// A VA-API device the frames are uploaded to before encoding.
    pub device: Option<&'static str>,
}

impl Encoder {
    /// The filter that turns the finished picture into what the encoder takes.
    pub fn pixel_format_filter(&self) -> &'static str {
        if self.device.is_some() {
            "format=nv12,hwupload"
        } else {
            "format=yuv420p"
        }
    }

    pub fn input_args(&self) -> Vec<String> {
        match self.device {
            Some(device) => vec!["-vaapi_device".into(), device.into()],
            None => Vec::new(),
        }
    }

    pub fn output_args(&self) -> Vec<String> {
        let mut args = vec!["-c:v".to_string(), self.name.to_string()];
        args.extend(self.args.iter().map(|arg| arg.to_string()));
        args
    }
}

/// Best picture for the size first, but for VideoToolbox: only macOS has it, and there x264
/// would take most of the processor's time. Bitrates suit 1080x1920 at up to 60 fps.
pub const PREFERENCE: &[Encoder] = &[
    Encoder {
        name: "h264_videotoolbox",
        args: &["-b:v", "10M", "-maxrate", "14M", "-profile:v", "high"],
        device: None,
    },
    Encoder {
        name: "libx264",
        args: &["-preset", "medium", "-crf", "20", "-profile:v", "high"],
        device: None,
    },
    Encoder {
        name: "h264_nvenc",
        args: &[
            "-preset",
            "p6",
            "-tune",
            "hq",
            "-rc",
            "vbr",
            "-cq",
            "23",
            "-b:v",
            "0",
            "-maxrate",
            "14M",
            "-bufsize",
            "28M",
            "-profile:v",
            "high",
        ],
        device: None,
    },
    Encoder {
        name: "h264_qsv",
        args: &[
            "-preset",
            "slower",
            "-global_quality",
            "23",
            "-profile:v",
            "high",
        ],
        device: None,
    },
    Encoder {
        name: "h264_amf",
        args: &[
            "-quality",
            "quality",
            "-rc",
            "cqp",
            "-qp_i",
            "22",
            "-qp_p",
            "24",
            "-profile:v",
            "high",
        ],
        device: None,
    },
    Encoder {
        name: "h264_mf",
        args: &["-b:v", "10M", "-hw_encoding", "1"],
        device: None,
    },
    Encoder {
        name: "h264_vaapi",
        args: &["-qp", "22", "-profile:v", "high"],
        device: Some("/dev/dri/renderD128"),
    },
    Encoder {
        name: "libopenh264",
        args: &["-b:v", "10M", "-maxrate", "14M", "-profile:v", "high"],
        device: None,
    },
];

/// The preferred encoders `ffmpeg -encoders` lists, best first.
pub fn listed(encoders: &str) -> Vec<&'static Encoder> {
    let names: Vec<&str> = encoders
        .lines()
        .filter_map(|line| {
            let mut words = line.split_whitespace();
            let flags = words.next()?;
            (flags.starts_with('V') && flags.len() == 6).then_some(())?;
            words.next()
        })
        .collect();
    PREFERENCE
        .iter()
        .filter(|encoder| names.contains(&encoder.name))
        .collect()
}

/// The arguments that encode a few frames with `encoder` and throw them away: listed
/// hardware encoders fail here when the hardware or its driver is missing.
pub fn probe_args(encoder: &Encoder) -> Vec<String> {
    let mut args: Vec<String> = ["-nostdin", "-hide_banner", "-loglevel", "error"]
        .iter()
        .map(|s| s.to_string())
        .collect();
    args.extend(encoder.input_args());
    args.extend(
        [
            "-f",
            "lavfi",
            "-i",
            "testsrc2=size=320x568:rate=30:duration=0.2",
            "-vf",
        ]
        .iter()
        .map(|s| s.to_string()),
    );
    args.push(encoder.pixel_format_filter().to_string());
    args.extend(encoder.output_args());
    args.extend(["-f", "null", "-"].iter().map(|s| s.to_string()));
    args
}

/// The best encoder `ffmpeg` has that works here. `run` runs a command and returns its output.
pub fn choose(
    ffmpeg: &std::path::Path,
    run: &mut dyn FnMut(&mut Command) -> Result<Output>,
) -> Result<&'static Encoder> {
    let output = run(Command::new(ffmpeg).args(["-hide_banner", "-encoders"]))?;
    let candidates = listed(&String::from_utf8_lossy(&output.stdout));
    for encoder in &candidates {
        let output = run(Command::new(ffmpeg).args(probe_args(encoder)))?;
        if output.status.success() {
            return Ok(encoder);
        }
    }
    let tried: Vec<&str> = candidates.iter().map(|e| e.name).collect();
    Err(crate::Error::NoEncoder(if tried.is_empty() {
        "none listed".into()
    } else {
        tried.join(", ")
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// From the LGPL build berber downloads for Linux.
    const LGPL: &str = "\
Encoders:
 V..... = Video
 A..... = Audio
 ------
 V....D libopenh264          OpenH264 H.264 / AVC / MPEG-4 AVC / MPEG-4 part 10 (codec h264)
 V....D h264_amf             AMD AMF H.264 Encoder (codec h264)
 V....D h264_nvenc           NVIDIA NVENC H.264 encoder (codec h264)
 V..... h264_qsv             H.264 / AVC / MPEG-4 AVC / MPEG-4 part 10 (Intel Quick Sync Video acceleration) (codec h264)
 V..... h264_v4l2m2m         V4L2 mem2mem H.264 encoder wrapper (codec h264)
 V....D h264_vaapi           H.264/AVC (VAAPI) (codec h264)
 V....D h264_vulkan          H.264/AVC (Vulkan) (codec h264)
 A....D aac                  AAC (Advanced Audio Coding)
";

    fn names(list: &[&Encoder]) -> Vec<&'static str> {
        list.iter().map(|e| e.name).collect()
    }

    #[test]
    fn best_listed_first() {
        assert_eq!(
            names(&listed(LGPL)),
            [
                "h264_nvenc",
                "h264_qsv",
                "h264_amf",
                "h264_vaapi",
                "libopenh264"
            ]
        );
        let gpl = format!("{LGPL} V....D libx264              libx264 H.264\n");
        assert_eq!(listed(&gpl)[0].name, "libx264");
        let mac = " V....D h264_videotoolbox    VideoToolbox H.264 Encoder (codec h264)\n";
        assert_eq!(names(&listed(mac)), ["h264_videotoolbox"]);
        let mac = format!("{mac} V....D libx264              libx264 H.264\n");
        assert_eq!(names(&listed(&mac)), ["h264_videotoolbox", "libx264"]);
        assert!(listed("").is_empty());
        assert!(listed(" A....D libx264 not really video\n").is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn probing_runs_each_until_one_works() {
        use std::os::unix::process::ExitStatusExt;
        let mut tried = Vec::new();
        let mut run = |command: &mut Command| -> Result<Output> {
            let args: Vec<String> = command
                .get_args()
                .map(|a| a.to_string_lossy().into_owned())
                .collect();
            let (stdout, code) = if args.contains(&"-encoders".to_string()) {
                (LGPL.as_bytes().to_vec(), 0)
            } else {
                let name = args[args.iter().position(|a| a == "-c:v").unwrap() + 1].clone();
                let code = if name == "h264_vaapi" { 0 } else { 1 };
                tried.push(name);
                (Vec::new(), code)
            };
            Ok(Output {
                status: std::process::ExitStatus::from_raw(code << 8),
                stdout,
                stderr: Vec::new(),
            })
        };
        let chosen = choose(std::path::Path::new("ffmpeg"), &mut run).unwrap();
        assert_eq!(chosen.name, "h264_vaapi");
        assert_eq!(tried, ["h264_nvenc", "h264_qsv", "h264_amf", "h264_vaapi"]);
        assert_eq!(chosen.pixel_format_filter(), "format=nv12,hwupload");
        assert_eq!(
            chosen.input_args(),
            ["-vaapi_device", "/dev/dri/renderD128"]
        );

        let mut none = |_: &mut Command| -> Result<Output> {
            Ok(Output {
                status: std::process::ExitStatus::from_raw(0),
                stdout: Vec::new(),
                stderr: Vec::new(),
            })
        };
        let err = choose(std::path::Path::new("ffmpeg"), &mut none).unwrap_err();
        assert_eq!(
            err.to_string(),
            "ffmpeg has no H.264 encoder that works here (tried: none listed)"
        );
    }

    #[test]
    fn probe_command() {
        let args = probe_args(&PREFERENCE[0]);
        assert_eq!(args[args.len() - 3..], ["-f", "null", "-"]);
        assert!(args.contains(&"format=yuv420p".to_string()));
        assert!(!args.contains(&"-vaapi_device".to_string()));
    }
}
