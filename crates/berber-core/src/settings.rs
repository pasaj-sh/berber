use std::fs;
use std::path::{Path, PathBuf};

use directories::UserDirs;
use serde::{Deserialize, Serialize};

use crate::render::edit::{BubbleStyle, Corner, Font};
use crate::{Error, Result};

/// How long an end card may stay, in seconds.
const END_CARD_SECONDS: (f64, f64) = (0.5, 10.0);

text_enum! {
    #[derive(Default)]
    pub enum Language {
        #[default]
        Turkish => "tr",
        English => "en",
    }
}

text_enum! {
    #[derive(Default)]
    pub enum Profile {
        #[default]
        Software => "software",
        JustChatting => "just_chatting",
        Gaming => "gaming",
        Mixed => "mixed",
    }
}

text_enum! {
    #[derive(Default)]
    pub enum WhisperModel {
        Fast => "fast",
        #[default]
        Balanced => "balanced",
        Best => "best",
    }
}

text_enum! {
    #[derive(Default)]
    pub enum Llm {
        #[default]
        ClaudeCode => "claude_code",
        ApiKey => "api_key",
    }
}

text_enum! {
    /// The Claude models berber offers; exact IDs from Anthropic's model list.
    #[derive(Default)]
    pub enum LlmModel {
        #[default]
        Opus5_5 => "claude-opus-5-5",
        Sonnet5_5 => "claude-sonnet-5-5",
        Haiku5_5 => "claude-haiku-5-5",
    }
}

impl LlmModel {
    /// Whether the API can retry a declined request on another model server-side.
    pub fn has_fallbacks(self) -> bool {
        matches!(self, Self::Opus5_5 | Self::Sonnet5_5)
    }
}

text_enum! {
    /// `auto` lets each step pick the effort it needs.
    #[derive(Default)]
    pub enum LlmEffort {
        #[default]
        Auto => "auto",
        Low => "low",
        Medium => "medium",
        High => "high",
        XHigh => "xhigh",
        Max => "max",
    }
}

impl LlmEffort {
    pub fn effort(self) -> Option<crate::llm::Effort> {
        use crate::llm::Effort;
        Some(match self {
            Self::Auto => return None,
            Self::Low => Effort::Low,
            Self::Medium => Effort::Medium,
            Self::High => Effort::High,
            Self::XHigh => Effort::XHigh,
            Self::Max => Effort::Max,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub language: Language,
    pub profile: Profile,
    pub whisper_model: WhisperModel,
    pub llm: Llm,
    pub llm_model: LlmModel,
    /// The cheaper model that reads the whole stream for candidate moments.
    pub llm_find_model: LlmModel,
    pub llm_effort: LlmEffort,
    /// Shorts scoring below this are dropped; unset means the profile's own threshold.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub min_score: Option<u8>,
    /// Mask swear words in on-screen text: titles, descriptions, chat messages, captions.
    pub censor: bool,
    /// The streamer's own names, projects and in-jokes, so speech recognition spells them right.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub vocabulary: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub output_dir: Option<PathBuf>,
    pub caption_font: Font,
    pub caption_uppercase: bool,
    /// `#RRGGBB`: the word being said.
    pub caption_accent: String,
    /// A PNG laid over every short.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub logo: Option<PathBuf>,
    pub logo_corner: Corner,
    /// Text shown after the short ends; empty means no end card.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub end_card: String,
    pub end_card_seconds: f64,
    pub bubble_style: BubbleStyle,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            language: Language::default(),
            profile: Profile::default(),
            whisper_model: WhisperModel::default(),
            llm: Llm::default(),
            llm_model: LlmModel::default(),
            llm_find_model: LlmModel::Haiku5_5,
            llm_effort: LlmEffort::default(),
            min_score: None,
            censor: true,
            vocabulary: Vec::new(),
            output_dir: None,
            caption_font: Font::Inter,
            caption_uppercase: false,
            caption_accent: "#FFE500".into(),
            logo: None,
            logo_corner: Corner::TopRight,
            end_card: String::new(),
            end_card_seconds: 2.0,
            bubble_style: BubbleStyle::Twitch,
        }
    }
}

impl Settings {
    pub const KEYS: &[&str] = &[
        "language",
        "profile",
        "whisper_model",
        "llm",
        "llm_model",
        "llm_find_model",
        "llm_effort",
        "min_score",
        "censor",
        "vocabulary",
        "output_dir",
        "caption_font",
        "caption_uppercase",
        "caption_accent",
        "logo",
        "logo_corner",
        "end_card",
        "end_card_seconds",
        "bubble_style",
    ];

    /// The score a short needs to be kept: the setting, or the profile's own threshold.
    pub fn min_score(&self) -> u8 {
        self.min_score
            .unwrap_or_else(|| self.profile.spec().min_score)
    }

    pub fn load(path: &Path) -> Result<Self> {
        let text = match fs::read_to_string(path) {
            Ok(text) => text,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(Self::default()),
            Err(err) => return Err(Error::io(path)(err)),
        };
        let settings: Self = toml::from_str(&text).map_err(|source| Error::ConfigParse {
            path: path.to_path_buf(),
            source,
        })?;
        settings.check()?;
        Ok(settings)
    }

    /// What `set` refuses, for a file edited by hand.
    fn check(&self) -> Result<()> {
        if !is_color(&self.caption_accent) {
            return Err(invalid_accent(&self.caption_accent));
        }
        if !(END_CARD_SECONDS.0..=END_CARD_SECONDS.1).contains(&self.end_card_seconds) {
            return Err(invalid_end_card_seconds(&self.end_card_seconds.to_string()));
        }
        Ok(())
    }

    pub fn save(&self, path: &Path) -> Result<()> {
        if let Some(dir) = path.parent() {
            crate::paths::create(dir.to_path_buf())?;
        }
        fs::write(path, toml::to_string(self)?).map_err(Error::io(path))
    }

    pub fn resolved_output_dir(&self) -> PathBuf {
        if let Some(dir) = &self.output_dir {
            return dir.clone();
        }
        let base = UserDirs::new().map(|dirs| {
            dirs.video_dir()
                .unwrap_or_else(|| dirs.home_dir())
                .to_path_buf()
        });
        base.unwrap_or_default().join("Berber")
    }

    pub fn get(&self, key: &str) -> Result<String> {
        Ok(match key {
            "language" => self.language.to_string(),
            "profile" => self.profile.to_string(),
            "whisper_model" => self.whisper_model.to_string(),
            "llm" => self.llm.to_string(),
            "llm_model" => self.llm_model.to_string(),
            "llm_find_model" => self.llm_find_model.to_string(),
            "llm_effort" => self.llm_effort.to_string(),
            "min_score" => self.min_score().to_string(),
            "censor" => self.censor.to_string(),
            "vocabulary" => self.vocabulary.join(", "),
            "output_dir" => self.resolved_output_dir().display().to_string(),
            "caption_font" => self.caption_font.to_string(),
            "caption_uppercase" => self.caption_uppercase.to_string(),
            "caption_accent" => self.caption_accent.clone(),
            "logo" => self
                .logo
                .as_ref()
                .map(|path| path.display().to_string())
                .unwrap_or_default(),
            "logo_corner" => self.logo_corner.to_string(),
            "end_card" => self.end_card.clone(),
            "end_card_seconds" => self.end_card_seconds.to_string(),
            "bubble_style" => self.bubble_style.to_string(),
            _ => return Err(Error::UnknownSetting(key.to_string())),
        })
    }

    /// An empty `output_dir`, `min_score`, `logo` or `end_card` value resets it to the default.
    /// `vocabulary` is a comma-separated list. A logo must be a PNG file that is there.
    pub fn set(&mut self, key: &str, value: &str) -> Result<()> {
        match key {
            "language" => {
                self.language = parse_value("language", value, Language::parse, Language::NAMES)?
            }
            "profile" => {
                self.profile = parse_value("profile", value, Profile::parse, Profile::NAMES)?
            }
            "whisper_model" => {
                self.whisper_model = parse_value(
                    "whisper_model",
                    value,
                    WhisperModel::parse,
                    WhisperModel::NAMES,
                )?
            }
            "llm" => self.llm = parse_value("llm", value, Llm::parse, Llm::NAMES)?,
            "llm_model" => {
                self.llm_model = parse_value("llm_model", value, LlmModel::parse, LlmModel::NAMES)?
            }
            "llm_find_model" => {
                self.llm_find_model =
                    parse_value("llm_find_model", value, LlmModel::parse, LlmModel::NAMES)?
            }
            "min_score" if value.is_empty() => self.min_score = None,
            "min_score" => {
                self.min_score = Some(
                    value
                        .parse()
                        .ok()
                        .filter(|score| (1..=10).contains(score))
                        .ok_or_else(|| Error::InvalidSetting {
                            key: "min_score",
                            value: value.to_string(),
                            expected: "1, 2, 3, 4, 5, 6, 7, 8, 9, 10".into(),
                        })?,
                )
            }
            "censor" => {
                self.censor = parse_value(
                    "censor",
                    value,
                    |text| text.parse().ok(),
                    &["true", "false"],
                )?
            }
            "llm_effort" => {
                self.llm_effort =
                    parse_value("llm_effort", value, LlmEffort::parse, LlmEffort::NAMES)?
            }
            "vocabulary" => {
                self.vocabulary = value
                    .split(',')
                    .map(str::trim)
                    .filter(|word| !word.is_empty())
                    .map(str::to_string)
                    .collect();
            }
            "output_dir" if value.is_empty() => self.output_dir = None,
            "output_dir" => {
                self.output_dir = Some(std::path::absolute(value).map_err(Error::io(value))?)
            }
            "caption_font" => {
                self.caption_font = parse_value("caption_font", value, Font::parse, Font::NAMES)?
            }
            "caption_uppercase" => {
                self.caption_uppercase = parse_value(
                    "caption_uppercase",
                    value,
                    |text| text.parse().ok(),
                    &["true", "false"],
                )?
            }
            "caption_accent" if is_color(value) => {
                self.caption_accent = format!("#{}", value.trim_start_matches('#').to_uppercase())
            }
            "caption_accent" => return Err(invalid_accent(value)),
            "logo" if value.is_empty() => self.logo = None,
            "logo" => {
                let path = std::path::absolute(value).map_err(Error::io(value))?;
                if !is_png(&path)? {
                    return Err(Error::InvalidSetting {
                        key: "logo",
                        value: value.to_string(),
                        expected: "a path to a PNG file".into(),
                    });
                }
                self.logo = Some(path);
            }
            "logo_corner" => {
                self.logo_corner = parse_value("logo_corner", value, Corner::parse, Corner::NAMES)?
            }
            "end_card" => self.end_card = value.trim().to_string(),
            "end_card_seconds" => {
                self.end_card_seconds = value
                    .parse()
                    .ok()
                    .filter(|s| (END_CARD_SECONDS.0..=END_CARD_SECONDS.1).contains(s))
                    .ok_or_else(|| invalid_end_card_seconds(value))?
            }
            "bubble_style" => {
                self.bubble_style = parse_value(
                    "bubble_style",
                    value,
                    BubbleStyle::parse,
                    BubbleStyle::NAMES,
                )?
            }
            _ => return Err(Error::UnknownSetting(key.to_string())),
        }
        Ok(())
    }
}

fn is_color(text: &str) -> bool {
    let digits = text.strip_prefix('#').unwrap_or(text);
    digits.len() == 6 && digits.bytes().all(|b| b.is_ascii_hexdigit())
}

fn invalid_accent(value: &str) -> Error {
    Error::InvalidSetting {
        key: "caption_accent",
        value: value.to_string(),
        expected: "a #RRGGBB color".into(),
    }
}

fn invalid_end_card_seconds(value: &str) -> Error {
    Error::InvalidSetting {
        key: "end_card_seconds",
        value: value.to_string(),
        expected: format!(
            "seconds from {} to {}",
            END_CARD_SECONDS.0, END_CARD_SECONDS.1
        ),
    }
}

fn is_png(path: &Path) -> Result<bool> {
    use std::io::Read;
    let mut head = [0u8; 8];
    match fs::File::open(path).and_then(|mut file| file.read_exact(&mut head)) {
        Ok(()) => Ok(&head == b"\x89PNG\r\n\x1a\n"),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(err) if err.kind() == std::io::ErrorKind::UnexpectedEof => Ok(false),
        Err(err) => Err(Error::io(path)(err)),
    }
}

fn parse_value<T>(
    key: &'static str,
    value: &str,
    parse: fn(&str) -> Option<T>,
    names: &[&str],
) -> Result<T> {
    parse(value).ok_or_else(|| Error::InvalidSetting {
        key,
        value: value.to_string(),
        expected: names.join(", "),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_file_gives_defaults() {
        let dir = tempfile::tempdir().unwrap();
        let settings = Settings::load(&dir.path().join("config.toml")).unwrap();
        assert_eq!(settings, Settings::default());
        assert_eq!(settings.language, Language::Turkish);
        assert_eq!(settings.profile, Profile::Software);
        assert_eq!(settings.whisper_model, WhisperModel::Balanced);
        assert_eq!(settings.llm, Llm::ClaudeCode);
        assert_eq!(settings.llm_model, LlmModel::Opus5_5);
        assert_eq!(settings.llm_effort, LlmEffort::Auto);
        assert_eq!(settings.llm_find_model, LlmModel::Haiku5_5);
        assert_eq!(settings.min_score, None);
        assert_eq!(settings.min_score(), 7);
        assert!(settings.censor);
        assert_eq!(settings.output_dir, None);
        assert!(settings.resolved_output_dir().ends_with("Berber"));
    }

    #[test]
    fn roundtrip() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("nested/config.toml");
        let mut settings = Settings::default();
        settings.set("language", "en").unwrap();
        settings.set("profile", "just_chatting").unwrap();
        settings.set("whisper_model", "best").unwrap();
        settings.set("llm", "api_key").unwrap();
        settings.set("llm_model", "claude-sonnet-5-5").unwrap();
        settings.set("llm_effort", "high").unwrap();
        settings.set("output_dir", "/tmp/shorts").unwrap();
        settings
            .set("vocabulary", " somestreamer, projeadi ,, botadi ")
            .unwrap();
        settings.save(&path).unwrap();

        let text = fs::read_to_string(&path).unwrap();
        assert!(text.contains("profile = \"just_chatting\""), "{text}");
        assert!(text.contains("llm_model = \"claude-sonnet-5-5\""), "{text}");
        assert!(
            text.contains("vocabulary = [\"somestreamer\", \"projeadi\", \"botadi\"]"),
            "{text}"
        );

        let loaded = Settings::load(&path).unwrap();
        assert_eq!(loaded, settings);
        assert_eq!(loaded.get("output_dir").unwrap(), "/tmp/shorts");
        assert_eq!(
            loaded.get("vocabulary").unwrap(),
            "somestreamer, projeadi, botadi"
        );

        let mut reset = loaded;
        reset.set("output_dir", "").unwrap();
        reset.set("vocabulary", "").unwrap();
        assert_eq!(reset.output_dir, None);
        assert!(reset.vocabulary.is_empty());
    }

    #[test]
    fn partial_file_fills_defaults() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        fs::write(&path, "language = \"en\"\n").unwrap();
        let settings = Settings::load(&path).unwrap();
        assert_eq!(settings.language, Language::English);
        assert_eq!(settings.profile, Profile::Software);
    }

    #[test]
    fn moment_settings() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        fs::write(&path, "profile = \"gaming\"\n").unwrap();
        let mut settings = Settings::load(&path).unwrap();
        assert_eq!(
            settings.llm_find_model,
            LlmModel::Haiku5_5,
            "not in the file"
        );
        assert!(settings.censor, "not in the file");
        assert_eq!(settings.get("min_score").unwrap(), "7", "the profile's");

        settings.set("llm_find_model", "claude-sonnet-5-5").unwrap();
        settings.set("min_score", "8").unwrap();
        settings.set("censor", "false").unwrap();
        settings.save(&path).unwrap();
        let loaded = Settings::load(&path).unwrap();
        assert_eq!(loaded.llm_find_model, LlmModel::Sonnet5_5);
        assert_eq!(loaded.min_score(), 8);
        assert!(!loaded.censor);
        assert_eq!(loaded.get("censor").unwrap(), "false");

        let mut reset = loaded;
        reset.set("min_score", "").unwrap();
        assert_eq!(reset.min_score, None);
        for bad in ["0", "11", "seven", "7.5"] {
            assert!(
                matches!(
                    reset.set("min_score", bad),
                    Err(Error::InvalidSetting {
                        key: "min_score",
                        ..
                    })
                ),
                "{bad}"
            );
        }
        assert!(reset.set("censor", "yes").is_err());
        assert!(reset.set("llm_find_model", "haiku").is_err());
    }

    #[test]
    fn brand_kit() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        let mut settings = Settings::default();
        assert_eq!(settings.get("caption_font").unwrap(), "inter");
        assert_eq!(settings.get("caption_accent").unwrap(), "#FFE500");
        assert_eq!(settings.get("logo").unwrap(), "");
        assert_eq!(settings.get("end_card").unwrap(), "");

        let logo = dir.path().join("logo.png");
        fs::write(&logo, b"\x89PNG\r\n\x1a\nrest of it").unwrap();
        let not_png = dir.path().join("logo.jpg");
        fs::write(&not_png, [0xFF, 0xD8, 0xFF, 0xE0, 0, 0, 0, 0]).unwrap();
        settings.set("caption_font", "bricolage").unwrap();
        settings.set("caption_uppercase", "true").unwrap();
        settings.set("caption_accent", "00ff7f").unwrap();
        settings.set("logo", logo.to_str().unwrap()).unwrap();
        settings.set("logo_corner", "bottom_left").unwrap();
        settings.set("end_card", "  Takip et!  ").unwrap();
        settings.set("end_card_seconds", "2.5").unwrap();
        settings.set("bubble_style", "kick").unwrap();
        settings.save(&path).unwrap();
        let loaded = Settings::load(&path).unwrap();
        assert_eq!(loaded, settings);
        assert_eq!(loaded.caption_font, Font::Bricolage);
        assert!(loaded.caption_uppercase);
        assert_eq!(loaded.caption_accent, "#00FF7F");
        assert_eq!(loaded.logo.as_deref(), Some(logo.as_path()));
        assert_eq!(loaded.logo_corner, Corner::BottomLeft);
        assert_eq!(loaded.end_card, "Takip et!");
        assert_eq!(loaded.end_card_seconds, 2.5);
        assert_eq!(loaded.bubble_style, BubbleStyle::Kick);

        let missing = dir.path().join("missing.png");
        let bad: [(&str, &str); 10] = [
            ("caption_font", "comic"),
            ("caption_uppercase", "yes"),
            ("caption_accent", "yellow"),
            ("caption_accent", "#FFF"),
            ("logo", not_png.to_str().unwrap()),
            ("logo", missing.to_str().unwrap()),
            ("logo_corner", "center"),
            ("end_card_seconds", "0"),
            ("end_card_seconds", "30"),
            ("bubble_style", "youtube"),
        ];
        let mut checked = loaded.clone();
        for (key, value) in bad {
            let err = checked.set(key, value).unwrap_err();
            assert!(
                matches!(err, Error::InvalidSetting { key: k, .. } if k == key),
                "{key} = {value}: {err}"
            );
        }
        assert_eq!(checked, loaded, "nothing changed");

        checked.set("logo", "").unwrap();
        checked.set("end_card", "").unwrap();
        assert_eq!((checked.logo, checked.end_card.as_str()), (None, ""));

        fs::write(&path, "caption_accent = \"red\"\n").unwrap();
        assert!(matches!(
            Settings::load(&path),
            Err(Error::InvalidSetting {
                key: "caption_accent",
                ..
            })
        ));
        fs::write(&path, "end_card_seconds = 60.0\n").unwrap();
        assert!(Settings::load(&path).is_err());
    }

    #[test]
    fn invalid_file_is_an_error() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        fs::write(&path, "language = \"de\"\n").unwrap();
        assert!(matches!(
            Settings::load(&path),
            Err(Error::ConfigParse { .. })
        ));
    }

    #[test]
    fn get_and_set_errors() {
        let mut settings = Settings::default();
        for key in Settings::KEYS {
            settings.get(key).unwrap();
        }
        assert!(matches!(
            settings.get("api_key"),
            Err(Error::UnknownSetting(_))
        ));
        assert!(matches!(
            settings.set("colour", "red"),
            Err(Error::UnknownSetting(_))
        ));

        let err = settings.set("profile", "nope").unwrap_err();
        assert!(matches!(err, Error::InvalidSetting { key: "profile", .. }));
        assert_eq!(
            err.to_string(),
            "invalid value `nope` for profile (expected one of: software, just_chatting, gaming, mixed)"
        );
        assert_eq!(settings.profile, Profile::Software);
    }

    #[test]
    fn llm_model_accepts_only_known_ids() {
        let mut settings = Settings::default();
        for id in ["claude-opus-5-5", "claude-sonnet-5-5", "claude-haiku-5-5"] {
            settings.set("llm_model", id).unwrap();
            assert_eq!(settings.get("llm_model").unwrap(), id);
        }
        for bad in [
            "opus",
            "claude-opus-5.5",
            "claude-opus-5-5-20261201",
            "gpt-5",
            "",
        ] {
            let err = settings.set("llm_model", bad).unwrap_err();
            assert!(
                matches!(
                    err,
                    Error::InvalidSetting {
                        key: "llm_model",
                        ..
                    }
                ),
                "{bad}: {err}"
            );
        }
        assert_eq!(settings.llm_model, LlmModel::Haiku5_5);
        assert!(!LlmModel::Haiku5_5.has_fallbacks());
        assert!(LlmModel::Opus5_5.has_fallbacks());

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        fs::write(&path, "llm_model = \"claude-opus-4-1\"\n").unwrap();
        assert!(matches!(
            Settings::load(&path),
            Err(Error::ConfigParse { .. })
        ));

        settings.set("llm_effort", "auto").unwrap();
        assert_eq!(settings.llm_effort.effort(), None);
        settings.set("llm_effort", "xhigh").unwrap();
        assert_eq!(
            settings.llm_effort.effort(),
            Some(crate::llm::Effort::XHigh)
        );
        assert!(settings.set("llm_effort", "extreme").is_err());
    }
}
