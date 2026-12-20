//! What berber tells the user while it works, as keys with parameters. A UI words each key in
//! the user's language; [`Display`](std::fmt::Display) is the English wording the CLI prints.

use std::fmt;

use crate::framing::Layout;
use crate::paths::human_bytes;
use crate::pipeline::{Spend, clock};

#[derive(Debug, Clone, PartialEq)]
pub enum Message {
    /// How far into the stream the stage is: `0:12:00 of 2:00:00`.
    At {
        at_s: f64,
        total_s: Option<f64>,
    },
    ChoosingFormat,
    Downloading {
        done: Option<u64>,
        total: Option<u64>,
        /// The total is yt-dlp's guess.
        total_is_estimate: bool,
        bytes_per_s: Option<f64>,
        left_s: Option<f64>,
    },
    FinishingDownload,
    FetchingChat {
        messages: usize,
        at_s: f64,
    },
    ChatFetched {
        messages: usize,
    },
    NoChat,
    /// `languages` are shares of the speech in percent, largest first.
    Transcribed {
        words: usize,
        languages: Vec<(String, f64)>,
    },
    MeasuringLoudness,
    SignalsMeasured {
        chat_bursts: usize,
        loud_stretches: usize,
        silent_s: f64,
    },
    WindowsRead {
        done: usize,
        total: usize,
    },
    MomentsFound {
        worth_cutting: usize,
        windows: usize,
        spend: Spend,
    },
    CandidatesCut {
        done: usize,
        total: usize,
    },
    FindingChatMessages,
    ShortsMade {
        shorts: usize,
        candidates: usize,
        added: usize,
        updated: usize,
        removed: usize,
        decided: usize,
        spend: Spend,
    },
    FramingMoment {
        done: usize,
        total: usize,
    },
    OnlyLayout {
        layout: Layout,
    },
    ShortsLookedAt {
        done: usize,
        total: usize,
    },
    LayoutsChosen {
        done: usize,
        total: usize,
    },
    LayoutsCounted {
        counts: Vec<(Layout, usize)>,
        spend: Spend,
    },
    RenderingShort {
        number: usize,
        total: usize,
    },
}

impl Message {
    /// A stable name for the message, to look its wording up by.
    pub fn key(&self) -> &'static str {
        match self {
            Self::At { .. } => "at",
            Self::ChoosingFormat => "choosing_format",
            Self::Downloading { .. } => "downloading",
            Self::FinishingDownload => "finishing_download",
            Self::FetchingChat { .. } => "fetching_chat",
            Self::ChatFetched { .. } => "chat_fetched",
            Self::NoChat => "no_chat",
            Self::Transcribed { .. } => "transcribed",
            Self::MeasuringLoudness => "measuring_loudness",
            Self::SignalsMeasured { .. } => "signals_measured",
            Self::WindowsRead { .. } => "windows_read",
            Self::MomentsFound { .. } => "moments_found",
            Self::CandidatesCut { .. } => "candidates_cut",
            Self::FindingChatMessages => "finding_chat_messages",
            Self::ShortsMade { .. } => "shorts_made",
            Self::FramingMoment { .. } => "framing_moment",
            Self::OnlyLayout { .. } => "only_layout",
            Self::ShortsLookedAt { .. } => "shorts_looked_at",
            Self::LayoutsChosen { .. } => "layouts_chosen",
            Self::LayoutsCounted { .. } => "layouts_counted",
            Self::RenderingShort { .. } => "rendering_short",
        }
    }
}

impl fmt::Display for Message {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::At {
                at_s,
                total_s: Some(total),
            } => write!(f, "{} of {}", clock(*at_s), clock(*total)),
            Self::At {
                at_s,
                total_s: None,
            } => f.write_str(&clock(*at_s)),
            Self::ChoosingFormat => f.write_str("choosing a format"),
            Self::Downloading {
                done,
                total,
                total_is_estimate,
                bytes_per_s,
                left_s,
            } => {
                match (done, total) {
                    (Some(done), Some(total)) => {
                        let about = if *total_is_estimate { "~" } else { "" };
                        write!(
                            f,
                            "{} of {about}{}",
                            human_bytes(*done),
                            human_bytes(*total)
                        )?
                    }
                    (Some(done), None) => f.write_str(&human_bytes(*done))?,
                    _ => f.write_str("downloading")?,
                }
                if let Some(speed) = bytes_per_s.filter(|speed| *speed >= 1.0) {
                    write!(f, ", {}/s", human_bytes(speed as u64))?;
                }
                if let Some(left) = left_s {
                    write!(f, ", {} left", clock(*left))?;
                }
                Ok(())
            }
            Self::FinishingDownload => f.write_str("finishing the download"),
            Self::FetchingChat { messages, at_s } => {
                write!(f, "{messages} messages, at {}", clock(*at_s))
            }
            Self::ChatFetched { messages } => write!(f, "{messages} messages"),
            Self::NoChat => f.write_str("no chat for this source"),
            Self::Transcribed { words, languages } => {
                write!(f, "{words} words")?;
                let shares: Vec<String> = languages
                    .iter()
                    .map(|(lang, share)| format!("{lang} {share:.0}%"))
                    .collect();
                if !shares.is_empty() {
                    write!(f, ": {}", shares.join(", "))?;
                }
                Ok(())
            }
            Self::MeasuringLoudness => f.write_str("measuring loudness"),
            Self::SignalsMeasured {
                chat_bursts,
                loud_stretches,
                silent_s,
            } => write!(
                f,
                "{chat_bursts} chat bursts, {loud_stretches} loud stretches, {:.0} min without speech",
                silent_s / 60.0
            ),
            Self::WindowsRead { done, total } => write!(f, "{done} of {total} windows"),
            Self::MomentsFound {
                worth_cutting,
                windows,
                spend,
            } => write!(
                f,
                "{worth_cutting} candidates worth cutting from {windows} windows; {}",
                spend.summary()
            ),
            Self::CandidatesCut { done, total } => {
                write!(f, "{done} of {total} candidates cut")
            }
            Self::FindingChatMessages => f.write_str("finding the chat messages shorts answer"),
            Self::ShortsMade {
                shorts,
                candidates,
                added,
                updated,
                removed,
                decided,
                spend,
            } => write!(
                f,
                "{shorts} shorts from {candidates} candidates ({added} new, {updated} updated, \
                 {removed} removed, {decided} kept as decided); {}",
                spend.summary()
            ),
            Self::FramingMoment { done, total } => write!(f, "moment {done} of {total}"),
            Self::OnlyLayout { layout } => {
                write!(f, "{layout} is the only layout this stream allows")
            }
            Self::ShortsLookedAt { done, total } => {
                write!(f, "{done} of {total} shorts looked at")
            }
            Self::LayoutsChosen { done, total } => write!(f, "{done} of {total} shorts chosen"),
            Self::LayoutsCounted { counts, spend } => {
                let counts: Vec<String> = counts.iter().map(|(l, n)| format!("{n} {l}")).collect();
                write!(f, "{}; {}", counts.join(", "), spend.summary())
            }
            Self::RenderingShort { number, total } => write!(f, "short {number} of {total}"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spend() -> Spend {
        Spend {
            calls: 3,
            input_tokens: 2500,
            output_tokens: 300,
            ..Spend::default()
        }
    }

    #[test]
    fn english_wording() {
        let cases = [
            (
                Message::At {
                    at_s: 720.0,
                    total_s: Some(7200.0),
                },
                "0:12:00 of 2:00:00",
            ),
            (
                Message::At {
                    at_s: 61.0,
                    total_s: None,
                },
                "0:01:01",
            ),
            (
                Message::Downloading {
                    done: Some(52_573_324),
                    total: Some(606_932_472),
                    total_is_estimate: true,
                    bytes_per_s: Some(5_306_685.7),
                    left_s: Some(101.8),
                },
                "52.6 MB of ~606.9 MB, 5.3 MB/s, 0:01:41 left",
            ),
            (
                Message::Downloading {
                    done: None,
                    total: None,
                    total_is_estimate: false,
                    bytes_per_s: Some(0.5),
                    left_s: None,
                },
                "downloading",
            ),
            (
                Message::FetchingChat {
                    messages: 1200,
                    at_s: 3600.0,
                },
                "1200 messages, at 1:00:00",
            ),
            (Message::NoChat, "no chat for this source"),
            (
                Message::Transcribed {
                    words: 11071,
                    languages: vec![("tr".into(), 97.2), ("en".into(), 2.8)],
                },
                "11071 words: tr 97%, en 3%",
            ),
            (
                Message::Transcribed {
                    words: 0,
                    languages: Vec::new(),
                },
                "0 words",
            ),
            (
                Message::SignalsMeasured {
                    chat_bursts: 4,
                    loud_stretches: 2,
                    silent_s: 600.0,
                },
                "4 chat bursts, 2 loud stretches, 10 min without speech",
            ),
            (
                Message::MomentsFound {
                    worth_cutting: 9,
                    windows: 12,
                    spend: spend(),
                },
                "9 candidates worth cutting from 12 windows; 3 calls, 2.5k tokens in, 300 out",
            ),
            (
                Message::ShortsMade {
                    shorts: 5,
                    candidates: 9,
                    added: 2,
                    updated: 3,
                    removed: 1,
                    decided: 4,
                    spend: spend(),
                },
                "5 shorts from 9 candidates (2 new, 3 updated, 1 removed, 4 kept as decided); \
                 3 calls, 2.5k tokens in, 300 out",
            ),
            (
                Message::OnlyLayout {
                    layout: Layout::Face,
                },
                "face is the only layout this stream allows",
            ),
            (
                Message::LayoutsCounted {
                    counts: vec![(Layout::FaceScreen, 3), (Layout::Face, 1)],
                    spend: spend(),
                },
                "3 face_screen, 1 face; 3 calls, 2.5k tokens in, 300 out",
            ),
            (
                Message::RenderingShort {
                    number: 2,
                    total: 7,
                },
                "short 2 of 7",
            ),
        ];
        for (message, english) in cases {
            assert_eq!(message.to_string(), english, "{}", message.key());
        }
    }

    #[test]
    fn every_message_has_its_own_key() {
        let all = [
            Message::At {
                at_s: 0.0,
                total_s: None,
            },
            Message::ChoosingFormat,
            Message::Downloading {
                done: None,
                total: None,
                total_is_estimate: false,
                bytes_per_s: None,
                left_s: None,
            },
            Message::FinishingDownload,
            Message::FetchingChat {
                messages: 0,
                at_s: 0.0,
            },
            Message::ChatFetched { messages: 0 },
            Message::NoChat,
            Message::Transcribed {
                words: 0,
                languages: Vec::new(),
            },
            Message::MeasuringLoudness,
            Message::SignalsMeasured {
                chat_bursts: 0,
                loud_stretches: 0,
                silent_s: 0.0,
            },
            Message::WindowsRead { done: 0, total: 0 },
            Message::MomentsFound {
                worth_cutting: 0,
                windows: 0,
                spend: Spend::default(),
            },
            Message::CandidatesCut { done: 0, total: 0 },
            Message::FindingChatMessages,
            Message::ShortsMade {
                shorts: 0,
                candidates: 0,
                added: 0,
                updated: 0,
                removed: 0,
                decided: 0,
                spend: Spend::default(),
            },
            Message::FramingMoment { done: 0, total: 0 },
            Message::OnlyLayout {
                layout: Layout::Face,
            },
            Message::ShortsLookedAt { done: 0, total: 0 },
            Message::LayoutsChosen { done: 0, total: 0 },
            Message::LayoutsCounted {
                counts: Vec::new(),
                spend: Spend::default(),
            },
            Message::RenderingShort {
                number: 0,
                total: 0,
            },
        ];
        let mut keys: Vec<&str> = all.iter().map(Message::key).collect();
        keys.sort_unstable();
        keys.dedup();
        assert_eq!(keys.len(), all.len());
        for message in &all {
            assert!(!message.to_string().is_empty(), "{}", message.key());
        }
    }
}
