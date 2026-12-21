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
    /// Learn from approved and rejected shorts how to cut the next ones.
    pub learn: bool,
    /// Pass short rejection notes on to Claude, word for word.
    pub learn_from_notes: bool,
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
            learn: true,
            learn_from_notes: false,
        }
    }
}

impl Settings {
    pub const KEYS: &[&str] = Key::NAMES;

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
        Ok(self.value(parse_key(key)?))
    }

    /// The value as `config` shows it; unset ones show what they come to.
    pub fn value(&self, key: Key) -> String {
        match key {
            Key::Language => self.language.to_string(),
            Key::Profile => self.profile.to_string(),
            Key::WhisperModel => self.whisper_model.to_string(),
            Key::Llm => self.llm.to_string(),
            Key::LlmModel => self.llm_model.to_string(),
            Key::LlmFindModel => self.llm_find_model.to_string(),
            Key::LlmEffort => self.llm_effort.to_string(),
            Key::MinScore => self.min_score().to_string(),
            Key::Censor => self.censor.to_string(),
            Key::Vocabulary => self.vocabulary.join(", "),
            Key::OutputDir => self.resolved_output_dir().display().to_string(),
            Key::CaptionFont => self.caption_font.to_string(),
            Key::CaptionUppercase => self.caption_uppercase.to_string(),
            Key::CaptionAccent => self.caption_accent.clone(),
            Key::Logo => self
                .logo
                .as_ref()
                .map(|path| path.display().to_string())
                .unwrap_or_default(),
            Key::LogoCorner => self.logo_corner.to_string(),
            Key::EndCard => self.end_card.clone(),
            Key::EndCardSeconds => self.end_card_seconds.to_string(),
            Key::BubbleStyle => self.bubble_style.to_string(),
            Key::Learn => self.learn.to_string(),
            Key::LearnFromNotes => self.learn_from_notes.to_string(),
        }
    }

    /// Every setting with its description, allowed values and current value, in the order a
    /// settings screen shows them.
    pub fn list(&self) -> Vec<Entry> {
        let defaults = Self::default();
        Key::all()
            .map(|key| {
                let value = self.value(key);
                Entry {
                    meta: key.meta(),
                    is_default: value == defaults.value(key),
                    default: defaults.value(key),
                    value,
                }
            })
            .collect()
    }

    /// What `value` would become, or why `key` does not take it; changes nothing.
    pub fn validate(&self, key: Key, value: &str) -> Result<String> {
        let mut changed = self.clone();
        changed.set_value(key, value)?;
        Ok(changed.value(key))
    }

    /// An empty `output_dir`, `min_score`, `logo` or `end_card` value resets it to the default.
    /// `vocabulary` is a comma-separated list. A logo must be a PNG file that is there.
    pub fn set(&mut self, key: &str, value: &str) -> Result<()> {
        self.set_value(parse_key(key)?, value)
    }

    pub fn set_value(&mut self, key: Key, value: &str) -> Result<()> {
        let bool_value =
            |key| parse_value(key, value, |text| text.parse().ok(), &["true", "false"]);
        match key {
            Key::Language => {
                self.language = parse_value("language", value, Language::parse, Language::NAMES)?
            }
            Key::Profile => {
                self.profile = parse_value("profile", value, Profile::parse, Profile::NAMES)?
            }
            Key::WhisperModel => {
                self.whisper_model = parse_value(
                    "whisper_model",
                    value,
                    WhisperModel::parse,
                    WhisperModel::NAMES,
                )?
            }
            Key::Llm => self.llm = parse_value("llm", value, Llm::parse, Llm::NAMES)?,
            Key::LlmModel => {
                self.llm_model = parse_value("llm_model", value, LlmModel::parse, LlmModel::NAMES)?
            }
            Key::LlmFindModel => {
                self.llm_find_model =
                    parse_value("llm_find_model", value, LlmModel::parse, LlmModel::NAMES)?
            }
            Key::MinScore if value.is_empty() => self.min_score = None,
            Key::MinScore => {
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
            Key::Censor => {
                self.censor = parse_value(
                    "censor",
                    value,
                    |text| text.parse().ok(),
                    &["true", "false"],
                )?
            }
            Key::LlmEffort => {
                self.llm_effort =
                    parse_value("llm_effort", value, LlmEffort::parse, LlmEffort::NAMES)?
            }
            Key::Vocabulary => {
                self.vocabulary = value
                    .split(',')
                    .map(str::trim)
                    .filter(|word| !word.is_empty())
                    .map(str::to_string)
                    .collect();
            }
            Key::OutputDir if value.is_empty() => self.output_dir = None,
            Key::OutputDir => {
                self.output_dir = Some(std::path::absolute(value).map_err(Error::io(value))?)
            }
            Key::CaptionFont => {
                self.caption_font = parse_value("caption_font", value, Font::parse, Font::NAMES)?
            }
            Key::CaptionUppercase => {
                self.caption_uppercase = parse_value(
                    "caption_uppercase",
                    value,
                    |text| text.parse().ok(),
                    &["true", "false"],
                )?
            }
            Key::CaptionAccent if is_color(value) => {
                self.caption_accent = format!("#{}", value.trim_start_matches('#').to_uppercase())
            }
            Key::CaptionAccent => return Err(invalid_accent(value)),
            Key::Logo if value.is_empty() => self.logo = None,
            Key::Logo => {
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
            Key::LogoCorner => {
                self.logo_corner = parse_value("logo_corner", value, Corner::parse, Corner::NAMES)?
            }
            Key::EndCard => self.end_card = value.trim().to_string(),
            Key::EndCardSeconds => {
                self.end_card_seconds = value
                    .parse()
                    .ok()
                    .filter(|s| (END_CARD_SECONDS.0..=END_CARD_SECONDS.1).contains(s))
                    .ok_or_else(|| invalid_end_card_seconds(value))?
            }
            Key::BubbleStyle => {
                self.bubble_style = parse_value(
                    "bubble_style",
                    value,
                    BubbleStyle::parse,
                    BubbleStyle::NAMES,
                )?
            }
            Key::Learn => self.learn = bool_value("learn")?,
            Key::LearnFromNotes => self.learn_from_notes = bool_value("learn_from_notes")?,
        }
        Ok(())
    }
}

fn parse_key(key: &str) -> Result<Key> {
    Key::parse(key).ok_or_else(|| Error::UnknownSetting(key.to_string()))
}

text_enum! {
    /// Every setting, by its name in the config file.
    pub enum Key {
        Language => "language",
        Profile => "profile",
        WhisperModel => "whisper_model",
        Llm => "llm",
        LlmModel => "llm_model",
        LlmFindModel => "llm_find_model",
        LlmEffort => "llm_effort",
        MinScore => "min_score",
        Censor => "censor",
        Vocabulary => "vocabulary",
        OutputDir => "output_dir",
        CaptionFont => "caption_font",
        CaptionUppercase => "caption_uppercase",
        CaptionAccent => "caption_accent",
        Logo => "logo",
        LogoCorner => "logo_corner",
        EndCard => "end_card",
        EndCardSeconds => "end_card_seconds",
        BubbleStyle => "bubble_style",
        Learn => "learn",
        LearnFromNotes => "learn_from_notes",
    }
}

text_enum! {
    /// Where a setting belongs on a settings screen.
    pub enum Group {
        General => "general",
        Speech => "speech",
        Claude => "claude",
        Shorts => "shorts",
        BrandKit => "brand_kit",
    }
}

/// What values a setting takes.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Kind {
    Choice(&'static [&'static str]),
    Bool,
    Integer {
        min: u32,
        max: u32,
    },
    Seconds {
        min: f64,
        max: f64,
    },
    /// `#RRGGBB`
    Color,
    Text,
    /// Words separated by commas.
    List,
    /// A path to a PNG file.
    Png,
    Directory,
}

impl Kind {
    /// The values allowed, in English, for the CLI.
    pub fn allowed(self) -> String {
        match self {
            Self::Choice(names) => names.join(", "),
            Self::Bool => "true, false".into(),
            Self::Integer { min, max } => format!("{min} to {max}"),
            Self::Seconds { min, max } => format!("{min} to {max} seconds"),
            Self::Color => "a #RRGGBB color".into(),
            Self::Text => "any text".into(),
            Self::List => "words separated by commas".into(),
            Self::Png => "a path to a PNG file".into(),
            Self::Directory => "a folder".into(),
        }
    }
}

/// What a settings screen needs to show and check a setting.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Meta {
    pub key: Key,
    pub group: Group,
    pub kind: Kind,
    /// English, for the CLI; a UI words it by the key.
    pub description: &'static str,
    /// An empty value puts the default back.
    pub resettable: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Entry {
    pub meta: Meta,
    pub value: String,
    pub default: String,
    pub is_default: bool,
}

impl Key {
    pub fn all() -> impl Iterator<Item = Key> {
        Self::NAMES.iter().filter_map(|name| Self::parse(name))
    }

    pub fn meta(self) -> Meta {
        let (group, kind, description, resettable) = match self {
            Self::Language => (
                Group::General,
                Kind::Choice(Language::NAMES),
                "the language berber's prompts expect and titles are written in",
                false,
            ),
            Self::Profile => (
                Group::General,
                Kind::Choice(Profile::NAMES),
                "what kind of stream it is, which decides what a good short is",
                false,
            ),
            Self::WhisperModel => (
                Group::Speech,
                Kind::Choice(WhisperModel::NAMES),
                "the speech-to-text model: faster or more accurate",
                false,
            ),
            Self::Llm => (
                Group::Claude,
                Kind::Choice(Llm::NAMES),
                "how berber reaches Claude: Claude Code's login, or an API key",
                false,
            ),
            Self::LlmModel => (
                Group::Claude,
                Kind::Choice(LlmModel::NAMES),
                "the model that cuts shorts and writes their titles",
                false,
            ),
            Self::LlmFindModel => (
                Group::Claude,
                Kind::Choice(LlmModel::NAMES),
                "the cheaper model that reads the whole stream for moments",
                false,
            ),
            Self::LlmEffort => (
                Group::Claude,
                Kind::Choice(LlmEffort::NAMES),
                "how hard Claude thinks; auto lets each step choose",
                false,
            ),
            Self::MinScore => (
                Group::Shorts,
                Kind::Integer { min: 1, max: 10 },
                "the score out of 10 a short needs to be kept; empty means the profile's",
                true,
            ),
            Self::Censor => (
                Group::General,
                Kind::Bool,
                "mask swear words in titles, descriptions, chat messages and captions",
                false,
            ),
            Self::Vocabulary => (
                Group::Speech,
                Kind::List,
                "names, projects and in-jokes, so speech recognition spells them right",
                true,
            ),
            Self::OutputDir => (
                Group::General,
                Kind::Directory,
                "where exported shorts go",
                true,
            ),
            Self::CaptionFont => (
                Group::BrandKit,
                Kind::Choice(Font::NAMES),
                "the captions' font",
                false,
            ),
            Self::CaptionUppercase => (
                Group::BrandKit,
                Kind::Bool,
                "captions in capital letters",
                false,
            ),
            Self::CaptionAccent => (
                Group::BrandKit,
                Kind::Color,
                "the color of the word being said",
                false,
            ),
            Self::Logo => (
                Group::BrandKit,
                Kind::Png,
                "a logo laid over every short",
                true,
            ),
            Self::LogoCorner => (
                Group::BrandKit,
                Kind::Choice(Corner::NAMES),
                "the corner the logo sits in",
                false,
            ),
            Self::EndCard => (
                Group::BrandKit,
                Kind::Text,
                "text shown after each short ends; empty means none",
                true,
            ),
            Self::EndCardSeconds => (
                Group::BrandKit,
                Kind::Seconds {
                    min: END_CARD_SECONDS.0,
                    max: END_CARD_SECONDS.1,
                },
                "how long the end card stays",
                false,
            ),
            Self::BubbleStyle => (
                Group::BrandKit,
                Kind::Choice(BubbleStyle::NAMES),
                "how the viewer message a short answers looks",
                false,
            ),
            Self::Learn => (
                Group::Shorts,
                Kind::Bool,
                "learn from approved and rejected shorts how to cut the next ones",
                false,
            ),
            Self::LearnFromNotes => (
                Group::Shorts,
                Kind::Bool,
                "pass rejection notes of up to 120 characters on to Claude, word for word",
                false,
            ),
        };
        Meta {
            key: self,
            group,
            kind,
            description,
            resettable,
        }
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
        assert_eq!(
            loaded.get("output_dir").unwrap(),
            std::path::absolute("/tmp/shorts")
                .unwrap()
                .display()
                .to_string()
        );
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
    fn every_setting_has_metadata() {
        let dir = tempfile::tempdir().unwrap();
        let logo = dir.path().join("logo.png");
        fs::write(&logo, b"\x89PNG\r\n\x1a\n").unwrap();
        let mut settings = Settings::default();
        settings.set("min_score", "8").unwrap();
        settings.set("vocabulary", "kelime").unwrap();
        settings.set("output_dir", "/tmp/shorts").unwrap();
        settings.set("logo", logo.to_str().unwrap()).unwrap();
        settings.set("end_card", "Takip et").unwrap();
        let file: toml::Table = toml::from_str(&toml::to_string(&settings).unwrap()).unwrap();
        let mut in_file: Vec<&str> = file.keys().map(String::as_str).collect();
        in_file.sort_unstable();
        let mut keys = Key::NAMES.to_vec();
        keys.sort_unstable();
        assert_eq!(
            in_file, keys,
            "every field of the file is a key, and the other way round"
        );

        let entries = settings.list();
        assert_eq!(entries.len(), Key::NAMES.len());
        for entry in &entries {
            let meta = entry.meta;
            let name = meta.key.as_str();
            assert!(!meta.description.is_empty(), "{name}");
            assert_eq!(entry.value, settings.get(name).unwrap(), "{name}");
            let mut fresh = Settings::default();
            if let Kind::Choice(options) = meta.kind {
                for option in options {
                    assert_eq!(fresh.validate(meta.key, option).unwrap(), *option, "{name}");
                }
            }
            if meta.kind == Kind::Bool {
                assert_eq!(fresh.validate(meta.key, "true").unwrap(), "true");
                assert_eq!(fresh.validate(meta.key, "false").unwrap(), "false");
            }
            if meta.resettable {
                fresh.set_value(meta.key, "").unwrap();
                assert_eq!(
                    fresh.value(meta.key),
                    Settings::default().value(meta.key),
                    "{name}"
                );
            }
            assert!(!meta.kind.allowed().is_empty());
        }
        let min_score = entries
            .iter()
            .find(|e| e.meta.key == Key::MinScore)
            .unwrap();
        assert_eq!(
            (min_score.value.as_str(), min_score.default.as_str()),
            ("8", "7")
        );
        assert!(!min_score.is_default);
        let learn = entries.iter().find(|e| e.meta.key == Key::Learn).unwrap();
        assert_eq!((learn.value.as_str(), learn.is_default), ("true", true));
        assert_eq!(learn.meta.group, Group::Shorts);

        assert!(matches!(
            settings.validate(Key::CaptionAccent, "red"),
            Err(Error::InvalidSetting {
                key: "caption_accent",
                ..
            })
        ));
        assert_eq!(
            settings.validate(Key::CaptionAccent, "00ff7f").unwrap(),
            "#00FF7F"
        );
        assert_eq!(
            settings.caption_accent, "#FFE500",
            "validating changes nothing"
        );
        assert_eq!(
            Key::EndCardSeconds.meta().kind.allowed(),
            "0.5 to 10 seconds"
        );
        assert_eq!(Key::MinScore.meta().kind.allowed(), "1 to 10");
    }

    #[test]
    fn learning_settings() {
        let mut settings = Settings::default();
        assert!(settings.learn);
        assert!(!settings.learn_from_notes);
        settings.set("learn", "false").unwrap();
        settings.set("learn_from_notes", "true").unwrap();
        assert!(!settings.learn && settings.learn_from_notes);
        assert!(matches!(
            settings.set("learn", "yes"),
            Err(Error::InvalidSetting { key: "learn", .. })
        ));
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
