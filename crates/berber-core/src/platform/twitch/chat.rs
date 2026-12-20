//! Chat replay from Twitch's public GraphQL endpoint, the one its own video player uses.
//!
//! Comments are paged by VOD offset only: paging by cursor now fails Twitch's integrity
//! check, while a page asked for by offset starts a little before it and runs past it.

use std::collections::HashSet;
use std::thread;
use std::time::{Duration, Instant};

use serde::Deserialize;

use crate::chat::{ChatMessage, Emote};
use crate::message::Message as Said;
use crate::pipeline::StageContext;
use crate::tools::download::USER_AGENT;
use crate::{Error, Result};

const GQL_URL: &str = "https://gql.twitch.tv/gql";
// The Twitch website's public client id; the endpoint refuses requests without a known one.
const CLIENT_ID: &str = "kimne78kx3ncx6brgo4mv6wki5h1ko";
const COMMENTS_QUERY_HASH: &str =
    "b70a3591ff0f4e0313d126c6a1502d79a1c02baebb288227c582044aa76adf6a";
const ATTEMPTS: u32 = 6;
const FIRST_RETRY_DELAY: Duration = Duration::from_secs(1);
const MAX_RESPONSE: u64 = 16 << 20;

pub(super) fn fetch(ctx: &mut StageContext, vod_id: &str) -> Result<Vec<ChatMessage>> {
    let client = Client::new(vod_id);
    let duration = ctx.stream().duration_s.filter(|d| *d > 0.0);
    paginate(duration, |offset, collected| {
        let message = Said::FetchingChat {
            messages: collected,
            at_s: offset,
        };
        let fraction = duration.map_or(0.0, |duration| offset / duration);
        ctx.progress(fraction, Some(message))?;
        client.page(ctx, offset)
    })
}

/// Asks for pages from the start until Twitch says there are no more, always moving forward
/// so a page that brings nothing new cannot loop forever.
fn paginate(
    end: Option<f64>,
    mut fetch: impl FnMut(f64, usize) -> Result<Page>,
) -> Result<Vec<ChatMessage>> {
    let mut seen = HashSet::new();
    let mut messages = Vec::new();
    let mut offset = 0.0;
    loop {
        let page = fetch(offset, messages.len())?;
        let latest = page
            .comments
            .iter()
            .map(|comment| comment.message.offset_s)
            .reduce(f64::max);
        for comment in page.comments {
            if seen.insert(comment.id) {
                messages.push(comment.message);
            }
        }
        let Some(latest) = latest.filter(|_| page.has_next) else {
            break;
        };
        offset = if latest > offset {
            latest
        } else {
            offset + 1.0
        };
        if end.is_some_and(|end| offset > end) {
            break;
        }
    }
    messages.sort_by(|a, b| a.offset_s.total_cmp(&b.offset_s));
    Ok(messages)
}

#[derive(Debug)]
struct Page {
    comments: Vec<Comment>,
    has_next: bool,
}

#[derive(Debug)]
struct Comment {
    id: String,
    message: ChatMessage,
}

#[derive(Debug)]
enum Failure {
    Retry(String),
    Fatal(Error),
}

struct Client {
    agent: ureq::Agent,
    vod_id: String,
}

impl Client {
    fn new(vod_id: &str) -> Self {
        let agent = ureq::Agent::config_builder()
            .user_agent(USER_AGENT)
            .timeout_global(Some(Duration::from_secs(30)))
            .build()
            .into();
        Self {
            agent,
            vod_id: vod_id.to_string(),
        }
    }

    fn page(&self, ctx: &StageContext, offset: f64) -> Result<Page> {
        let mut delay = FIRST_RETRY_DELAY;
        let mut attempt = 1;
        loop {
            ctx.check_cancelled()?;
            match self.try_page(offset) {
                Ok(page) => return Ok(page),
                Err(Failure::Fatal(err)) => return Err(err),
                Err(Failure::Retry(message)) if attempt == ATTEMPTS => {
                    return Err(Error::Chat(format!(
                        "{message} (gave up after {ATTEMPTS} tries)"
                    )));
                }
                Err(Failure::Retry(_)) => {
                    let until = Instant::now() + delay;
                    while Instant::now() < until {
                        ctx.check_cancelled()?;
                        thread::sleep(Duration::from_millis(100));
                    }
                    delay *= 2;
                    attempt += 1;
                }
            }
        }
    }

    fn try_page(&self, offset: f64) -> Result<Page, Failure> {
        let body = serde_json::json!({
            "operationName": "VideoCommentsByOffsetOrCursor",
            "variables": {
                "videoID": self.vod_id,
                "contentOffsetSeconds": offset.floor() as u64,
            },
            "extensions": {
                "persistedQuery": { "version": 1, "sha256Hash": COMMENTS_QUERY_HASH },
            },
        });
        let response = self
            .agent
            .post(GQL_URL)
            .header("Client-ID", CLIENT_ID)
            .send_json(&body);
        let bytes = match response {
            Ok(mut response) => response
                .body_mut()
                .with_config()
                .limit(MAX_RESPONSE)
                .read_to_vec()
                .map_err(|err| Failure::Retry(err.to_string()))?,
            Err(ureq::Error::StatusCode(code)) if code == 429 || code >= 500 => {
                return Err(Failure::Retry(format!("Twitch answered HTTP {code}")));
            }
            Err(ureq::Error::StatusCode(code)) => {
                return Err(Failure::Fatal(Error::Chat(format!(
                    "Twitch answered HTTP {code}"
                ))));
            }
            Err(err) => return Err(Failure::Retry(err.to_string())),
        };
        parse_page(&bytes)
    }
}

fn parse_page(json: &[u8]) -> Result<Page, Failure> {
    let response: Response = serde_json::from_slice(json).map_err(|err| {
        let message = format!("unexpected answer from Twitch: {err}");
        if err.is_syntax() || err.is_eof() {
            Failure::Retry(message)
        } else {
            Failure::Fatal(Error::Chat(message))
        }
    })?;
    let video = response.data.and_then(|data| data.video);
    if let Some(comments) = video.as_ref().and_then(|video| video.comments.as_ref()) {
        return Ok(Page {
            comments: comments
                .edges
                .iter()
                .map(|edge| convert(&edge.node))
                .collect(),
            has_next: comments.page_info.has_next_page,
        });
    }
    if let Some(error) = response.errors.first() {
        let code = error
            .extensions
            .as_ref()
            .and_then(|extensions| extensions.code.as_deref())
            .unwrap_or_default();
        return Err(match (code, error.message.as_str()) {
            ("IntegrityCheckFailed", _) | (_, "failed integrity check") => {
                Failure::Fatal(Error::Chat(
                    "Twitch now asks for a browser integrity token to read this chat, \
                     which berber cannot provide"
                        .into(),
                ))
            }
            ("PERSISTED_QUERY_NOT_FOUND", _) | (_, "PersistedQueryNotFound") => {
                Failure::Fatal(Error::Chat(
                    "Twitch no longer accepts the chat query berber sends; \
                     a newer berber is needed"
                        .into(),
                ))
            }
            (_, message) => Failure::Retry(message.to_string()),
        });
    }
    if video.is_none() {
        return Err(Failure::Fatal(Error::Chat(
            "Twitch did not find this VOD; it may have been deleted or be for subscribers only"
                .into(),
        )));
    }
    Err(Failure::Retry("Twitch sent no comments".into()))
}

fn convert(node: &Node) -> Comment {
    let commenter = node.commenter.as_ref();
    let user = commenter
        .and_then(|c| {
            c.display_name
                .clone()
                .filter(|name| !name.trim().is_empty())
        })
        .or_else(|| commenter.and_then(|c| c.login.clone()))
        .unwrap_or_else(|| "unknown".into());
    let message = node.message.as_ref();
    let fragments = message.map_or(&[][..], |m| &m.fragments[..]);
    Comment {
        id: node.id.clone(),
        message: ChatMessage {
            offset_s: node.content_offset_seconds,
            user,
            color: message
                .and_then(|m| m.user_color.clone())
                .filter(|color| !color.is_empty()),
            text: fragments.iter().map(|f| f.text.as_str()).collect(),
            badges: message.map_or_else(Vec::new, |m| {
                m.user_badges
                    .iter()
                    .map(|badge| format!("{}/{}", badge.set_id, badge.version))
                    .collect()
            }),
            emotes: fragments
                .iter()
                .filter_map(|fragment| {
                    let id = fragment.emote.as_ref()?.emote_id.clone()?;
                    Some(Emote {
                        id,
                        name: fragment.text.clone(),
                    })
                })
                .collect(),
        },
    }
}

#[derive(Deserialize)]
struct Response {
    data: Option<Data>,
    #[serde(default)]
    errors: Vec<GqlError>,
}

#[derive(Deserialize)]
struct GqlError {
    message: String,
    extensions: Option<GqlErrorExtensions>,
}

#[derive(Deserialize)]
struct GqlErrorExtensions {
    code: Option<String>,
}

#[derive(Deserialize)]
struct Data {
    video: Option<Video>,
}

#[derive(Deserialize)]
struct Video {
    comments: Option<Comments>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Comments {
    edges: Vec<Edge>,
    page_info: PageInfo,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PageInfo {
    has_next_page: bool,
}

#[derive(Deserialize)]
struct Edge {
    node: Node,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Node {
    id: String,
    commenter: Option<Commenter>,
    content_offset_seconds: f64,
    message: Option<Message>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Commenter {
    login: Option<String>,
    display_name: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Message {
    #[serde(default)]
    fragments: Vec<Fragment>,
    #[serde(default)]
    user_badges: Vec<Badge>,
    user_color: Option<String>,
}

#[derive(Deserialize)]
struct Fragment {
    text: String,
    emote: Option<FragmentEmote>,
}

#[derive(Deserialize)]
struct FragmentEmote {
    #[serde(rename = "emoteID")]
    emote_id: Option<String>,
}

#[derive(Deserialize)]
struct Badge {
    #[serde(rename = "setID")]
    set_id: String,
    version: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    const PAGE: &str = include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/testdata/twitch_comments_page.json"
    ));

    fn page(json: &str) -> Result<Page, Failure> {
        let value: serde_json::Value = serde_json::from_str(json).unwrap();
        let single = match value {
            serde_json::Value::Array(mut items) => items.remove(0),
            other => other,
        };
        parse_page(single.to_string().as_bytes())
    }

    fn fatal_message(result: Result<Page, Failure>) -> String {
        match result {
            Err(Failure::Fatal(err)) => err.to_string(),
            other => panic!("expected a fatal failure, got {other:?}"),
        }
    }

    #[test]
    fn parses_a_real_page() {
        let page = page(PAGE).unwrap();
        assert!(page.has_next);
        let messages: Vec<&ChatMessage> = page.comments.iter().map(|c| &c.message).collect();
        assert_eq!(messages.len(), 4);
        assert_eq!(page.comments[0].id, "00000000-0000-4000-8000-000000000001");
        assert_eq!(
            *messages[0],
            ChatMessage {
                offset_s: 155.0,
                user: "viewer_one".into(),
                color: Some("#DAA520".into()),
                text: "YAYIN BAŞLADI".into(),
                badges: vec!["subscriber/3".into()],
                emotes: Vec::new(),
            }
        );
        assert_eq!(messages[1].badges, ["moderator/1", "premium/1"]);
        assert_eq!(messages[2].text, "streamerDance streamerDance");
        assert_eq!(
            messages[2].emotes,
            vec![
                Emote {
                    id: "emotesv2_00000000000000000000000000000001".into(),
                    name: "streamerDance".into(),
                };
                2
            ]
        );
        assert_eq!(
            (
                messages[3].offset_s,
                messages[3].user.as_str(),
                &messages[3].color
            ),
            (480.0, "viewer_three", &None)
        );
        assert_eq!(messages[3].text, "selamlar");
    }

    #[test]
    fn missing_names_fall_back() {
        let json = r#"{"data": {"video": {"comments": {
            "edges": [
                {"node": {"id": "a", "commenter": {"login": "lower", "displayName": " "},
                          "contentOffsetSeconds": 3, "message": {"fragments": [{"text": "hi", "emote": null}],
                          "userBadges": [], "userColor": ""}}},
                {"node": {"id": "b", "commenter": null, "contentOffsetSeconds": 4, "message": null}}
            ],
            "pageInfo": {"hasNextPage": false}
        }}}}"#;
        let page = page(json).unwrap();
        assert!(!page.has_next);
        assert_eq!(page.comments[0].message.user, "lower");
        assert_eq!(page.comments[0].message.color, None);
        assert_eq!(page.comments[1].message.user, "unknown");
        assert_eq!(page.comments[1].message.text, "");
    }

    #[test]
    fn integrity_check_is_a_clear_failure() {
        let json = r#"[{"errors":[{"message":"failed integrity check","path":["video","comments"],
            "extensions":{"code":"IntegrityCheckFailed"}}],
            "data":{"video":{"id":"1234567890","comments":null}},
            "extensions":{"challenge":{"type":"integrity"}}}]"#;
        let message = fatal_message(page(json));
        assert!(message.contains("integrity"), "{message}");
    }

    #[test]
    fn other_answers() {
        let stale = r#"{"errors":[{"message":"PersistedQueryNotFound","extensions":{"code":"PERSISTED_QUERY_NOT_FOUND"}}]}"#;
        assert!(fatal_message(page(stale)).contains("newer berber"));

        let gone = r#"{"data":{"video":null}}"#;
        assert!(fatal_message(page(gone)).contains("did not find this VOD"));

        let busy =
            r#"{"errors":[{"message":"service timeout"}],"data":{"video":{"comments":null}}}"#;
        assert!(matches!(page(busy), Err(Failure::Retry(m)) if m == "service timeout"));

        assert!(matches!(
            parse_page(b"{\"data\": {"),
            Err(Failure::Retry(_))
        ));
        assert!(matches!(
            parse_page(br#"{"data": {"video": {"comments": {"edges": 3}}}}"#),
            Err(Failure::Fatal(_))
        ));
    }

    fn comment(id: &str, offset_s: f64) -> Comment {
        Comment {
            id: id.into(),
            message: ChatMessage {
                offset_s,
                user: "u".into(),
                color: None,
                text: id.into(),
                badges: Vec::new(),
                emotes: Vec::new(),
            },
        }
    }

    /// Pages like Twitch's: everything from a little before `offset`, at most `size` comments.
    fn fake_twitch(all: &[(&str, f64)], size: usize) -> impl FnMut(f64, usize) -> Result<Page> {
        let all: Vec<(String, f64)> = all.iter().map(|(id, t)| (id.to_string(), *t)).collect();
        move |offset, _| {
            let start = all
                .iter()
                .position(|(_, t)| *t >= offset - 10.0)
                .unwrap_or(all.len());
            let comments: Vec<Comment> = all[start..]
                .iter()
                .take(size)
                .map(|(id, t)| comment(id, *t))
                .collect();
            Ok(Page {
                has_next: start + comments.len() < all.len(),
                comments,
            })
        }
    }

    fn ids(messages: &[ChatMessage]) -> Vec<&str> {
        messages.iter().map(|m| m.text.as_str()).collect()
    }

    #[test]
    fn pagination_collects_everything_once_in_order() {
        let all: Vec<(String, f64)> = (0..250)
            .map(|n| (format!("c{n}"), f64::from(n / 3) * 7.0))
            .collect();
        let all: Vec<(&str, f64)> = all.iter().map(|(id, t)| (id.as_str(), *t)).collect();
        let mut offsets = Vec::new();
        let mut fetch = fake_twitch(&all, 59);
        let messages = paginate(Some(600.0), |offset, collected| {
            offsets.push((offset, collected));
            fetch(offset, collected)
        })
        .unwrap();
        assert_eq!(messages.len(), 250);
        let expected: Vec<&str> = all.iter().map(|(id, _)| *id).collect();
        assert_eq!(ids(&messages), expected);
        assert!(offsets.windows(2).all(|w| w[1].0 > w[0].0), "{offsets:?}");
        assert_eq!(offsets[0], (0.0, 0));
    }

    #[test]
    fn pagination_ends_on_a_page_without_progress() {
        let mut calls = Vec::new();
        let messages = paginate(Some(5.0), |offset, _| {
            calls.push(offset);
            Ok(Page {
                comments: vec![comment("same", 0.0)],
                has_next: true,
            })
        })
        .unwrap();
        assert_eq!(ids(&messages), ["same"]);
        assert_eq!(calls, [0.0, 1.0, 2.0, 3.0, 4.0, 5.0]);

        let mut calls = 0;
        let messages = paginate(None, |_, _| {
            calls += 1;
            Ok(Page {
                comments: Vec::new(),
                has_next: true,
            })
        })
        .unwrap();
        assert!(messages.is_empty());
        assert_eq!(calls, 1, "an empty page ends it");
    }

    #[test]
    fn pagination_stops_when_twitch_says_so_and_passes_errors_on() {
        let mut calls = 0;
        paginate(None, |_, _| {
            calls += 1;
            Ok(Page {
                comments: vec![comment("a", 9.0)],
                has_next: false,
            })
        })
        .unwrap();
        assert_eq!(calls, 1);

        let err = paginate(None, |_, _| Err(Error::Chat("nope".into()))).unwrap_err();
        assert!(matches!(err, Error::Chat(m) if m == "nope"));
    }

    #[test]
    fn same_second_comments_keep_page_order() {
        let mut pages = vec![
            Page {
                comments: vec![comment("b", 5.0), comment("c", 5.0)],
                has_next: true,
            },
            Page {
                comments: vec![comment("c", 5.0), comment("d", 5.0), comment("a", 2.0)],
                has_next: false,
            },
        ]
        .into_iter();
        let messages = paginate(None, |_, _| Ok(pages.next().unwrap())).unwrap();
        assert_eq!(ids(&messages), ["a", "b", "c", "d"]);
    }
}
