use std::{
    collections::{BTreeMap, HashMap, VecDeque},
    io::{BufReader, Read},
    ops::Range,
    path::{Path, PathBuf},
};

use anyhow::Result;
use jiff::Timestamp;
use serde_json::Value;

use crate::{
    session::{Rollout, Scope, Session},
    store::{open_source, visit_lines},
};

const PREVIEW_BYTES: usize = 24 * 1024 * 1024;
const PREVIEW_ITEMS: usize = 30_000;
const MESSAGE_BYTES: usize = 64 * 1024;
const TOOL_BYTES: usize = 10 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Role {
    User,
    Assistant,
    ToolCall,
    ToolOutput,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Source {
    Event,
    Response,
    History,
}

#[derive(Debug)]
pub struct Message {
    pub role: Role,
    pub time: Option<Timestamp>,
    pub body: String,
    pub truncated: bool,
    source: Source,
}

#[derive(Debug, Default)]
pub struct Timeline {
    pub messages: Vec<Message>,
    pub invalid_lines: usize,
    pub incomplete: bool,
    pub limited: bool,
}

pub fn read(
    root: &Path,
    session: &Session,
    rollout: Option<&Rollout>,
    cancelled: impl Fn() -> bool,
) -> Result<Timeline> {
    let mut timeline = Timeline::default();
    let mut bytes = 0;
    if let Some(rollout) = rollout {
        let reader = open_rollout(root, rollout)?;
        let status = visit_lines(BufReader::new(reader), &cancelled, |line| {
            let Some(value) = line.and_then(|line| serde_json::from_slice::<Value>(line).ok())
            else {
                timeline.invalid_lines += 1;
                return true;
            };
            if let Some(mut message) = extract(&value) {
                let limit = match message.role {
                    Role::ToolCall | Role::ToolOutput => TOOL_BYTES,
                    _ => MESSAGE_BYTES,
                };
                if message.body.len() > limit {
                    message
                        .body
                        .truncate(message.body.floor_char_boundary(limit));
                    message.truncated = true;
                }
                bytes += message.body.len();
                if timeline.messages.len() == PREVIEW_ITEMS || bytes > PREVIEW_BYTES {
                    timeline.limited = true;
                    return false;
                }
                timeline.messages.push(message);
            }
            true
        });
        timeline.incomplete = status.is_err();
        timeline.messages = dedupe(timeline.messages);
    }
    if timeline.messages.is_empty() && !cancelled() {
        timeline.messages = session
            .history
            .iter()
            .map(|text| Message {
                role: Role::User,
                time: None,
                body: text.clone(),
                truncated: false,
                source: Source::History,
            })
            .collect();
    }
    Ok(timeline)
}

#[derive(Default)]
pub struct SearchResult {
    pub indices: Vec<usize>,
    pub incomplete: usize,
    pub hits: HashMap<usize, SearchHit>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MatchKind {
    Title,
    Id,
    History,
    Message(Role),
}

pub struct SearchHit {
    pub kind: MatchKind,
    pub snippet: String,
    pub highlight: Range<usize>,
    pub file: Option<PathBuf>,
}

pub fn search(
    root: &Path,
    sessions: &[Session],
    candidates: Vec<usize>,
    query: &str,
    scope: Scope,
    cancelled: impl Fn() -> bool,
) -> SearchResult {
    let query = query.trim().to_lowercase();
    if query.is_empty() {
        return SearchResult {
            indices: candidates,
            ..Default::default()
        };
    }
    let mut result = SearchResult::default();
    for index in candidates {
        if cancelled() {
            break;
        }
        let session = &sessions[index];
        let metadata = excerpt(&session.title, &query, MatchKind::Title)
            .or_else(|| excerpt(&session.id.to_string(), &query, MatchKind::Id))
            .or_else(|| {
                session
                    .history
                    .iter()
                    .find_map(|text| excerpt(text, &query, MatchKind::History))
            });
        if let Some(hit) = metadata {
            result.indices.push(index);
            result.hits.insert(index, hit);
            continue;
        }
        let mut hit = None;
        let mut incomplete = false;
        for rollout in session
            .rollouts
            .iter()
            .filter(|rollout| scope.includes(rollout))
        {
            let Ok(reader) = open_rollout(root, rollout) else {
                incomplete = true;
                continue;
            };
            let status = visit_lines(BufReader::new(reader), &cancelled, |line| {
                let Some(value) = line.and_then(|line| serde_json::from_slice::<Value>(line).ok())
                else {
                    incomplete = true;
                    return true;
                };
                if let Some(message) = extract(&value)
                    && matches!(message.role, Role::User | Role::Assistant)
                {
                    hit = excerpt(&message.body, &query, MatchKind::Message(message.role));
                }
                hit.is_none()
            });
            incomplete |= status.is_err();
            if let Some(hit) = &mut hit {
                hit.file = Some(rollout.path.clone());
                break;
            }
            if cancelled() {
                break;
            }
        }
        if let Some(hit) = hit {
            result.indices.push(index);
            result.hits.insert(index, hit);
        }
        result.incomplete += usize::from(incomplete);
    }
    result
}

fn excerpt(text: &str, query: &str, kind: MatchKind) -> Option<SearchHit> {
    let hit = highlight_folded(text, query, 1).into_iter().next()?;
    let start = text[..hit.start]
        .char_indices()
        .rev()
        .nth(15)
        .map_or(0, |(offset, _)| offset);
    let end = text[start..]
        .char_indices()
        .nth(64)
        .map_or(text.len(), |(offset, _)| start + offset);
    let prefix = if start > 0 { "…" } else { "" };
    let mut snippet = String::from(prefix);
    snippet.push_str(&text[start..end]);
    let highlight = (prefix.len() + hit.start - start)..(prefix.len() + hit.end.min(end) - start);
    if end < text.len() {
        snippet.push('…');
    }
    Some(SearchHit {
        kind,
        snippet,
        highlight,
        file: None,
    })
}

fn open_rollout(root: &Path, rollout: &Rollout) -> Result<Box<dyn Read>> {
    let file = open_source(root, &rollout.path)?;
    if rollout.compressed {
        let mut reader = zstd::stream::read::Decoder::new(file)?;
        reader.window_log_max(28)?;
        Ok(Box::new(reader))
    } else {
        Ok(Box::new(file))
    }
}

fn extract(record: &Value) -> Option<Message> {
    let payload = record.get("payload")?;
    let kind = payload.get("type")?.as_str()?;
    let source;
    let (role, body) = match record.get("type")?.as_str()? {
        "event_msg" => {
            source = Source::Event;
            let role = match kind {
                "user_message" => Role::User,
                "agent_message" => Role::Assistant,
                _ => return None,
            };
            (role, payload.get("message")?.as_str()?.trim().to_owned())
        }
        "response_item" => {
            source = Source::Response;
            match kind {
                "message" => {
                    let role = match payload.get("role")?.as_str()? {
                        "user" => Role::User,
                        "assistant" => Role::Assistant,
                        _ => return None,
                    };
                    (role, content(payload.get("content")?))
                }
                "function_call" | "custom_tool_call" => {
                    let name = payload
                        .get("name")
                        .and_then(Value::as_str)
                        .unwrap_or("Tool");
                    let input = payload.get("arguments").or_else(|| payload.get("input"));
                    let body = input
                        .map(display_value)
                        .filter(|text| !text.is_empty())
                        .map_or_else(|| name.to_owned(), |text| format!("{name}\n{text}"));
                    (Role::ToolCall, body)
                }
                "function_call_output" | "custom_tool_call_output" => {
                    (Role::ToolOutput, display_value(payload.get("output")?))
                }
                _ => return None,
            }
        }
        _ => return None,
    };
    if body.is_empty() {
        return None;
    }
    let time = record
        .get("timestamp")
        .or_else(|| payload.get("timestamp"))
        .and_then(Value::as_str)
        .and_then(|value| value.parse().ok());
    Some(Message {
        role,
        time,
        body,
        source,
        truncated: false,
    })
}

fn content(content: &Value) -> String {
    let Some(items) = content.as_array() else {
        return content.as_str().unwrap_or_default().trim().to_owned();
    };
    items
        .iter()
        .filter_map(|item| match item.get("type")?.as_str()? {
            "text" | "input_text" | "output_text" => item.get("text")?.as_str(),
            _ => None,
        })
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .collect::<Vec<_>>()
        .join("\n\n")
}

fn display_value(value: &Value) -> String {
    match value {
        Value::String(text) => text.trim().to_owned(),
        Value::Null => String::new(),
        _ => value.to_string(),
    }
}

fn dedupe(messages: Vec<Message>) -> Vec<Message> {
    // Pair only different record sources with the same role, content and close timestamps.
    type ByTimestamp = BTreeMap<i64, VecDeque<usize>>;
    let mut pending: HashMap<(Role, String), [ByTimestamp; 2]> = HashMap::new();
    let mut suppressed = vec![false; messages.len()];
    for (index, message) in messages.iter().enumerate() {
        if !matches!(message.role, Role::User | Role::Assistant) || message.truncated {
            continue;
        }
        let Some(time) = message.time else {
            continue;
        };
        let time = time.as_millisecond();
        let source = usize::from(message.source == Source::Response);
        let normalized = message
            .body
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
        let queues = pending.entry((message.role, normalized)).or_default();
        let opposite = &mut queues[1 - source];
        let matched = opposite
            .range((time - 2000)..=(time + 2000))
            .filter_map(|(&stamp, indices)| indices.front().map(|&index| (stamp, index)))
            .min_by_key(|&(_, index)| index);
        if let Some((stamp, prior)) = matched {
            let queue = opposite.get_mut(&stamp).expect("Matched pending timestamp");
            queue.pop_front();
            if queue.is_empty() {
                opposite.remove(&stamp);
            }
            suppressed[if source == 1 { prior } else { index }] = true;
        } else {
            queues[source].entry(time).or_default().push_back(index);
        }
    }
    messages
        .into_iter()
        .zip(suppressed)
        .filter_map(|(message, suppressed)| (!suppressed).then_some(message))
        .collect()
}

pub fn highlight_ranges(text: &str, query: &str) -> Vec<Range<usize>> {
    let query = query.trim().to_lowercase();
    highlight_folded(text, &query, usize::MAX)
}

fn highlight_folded(text: &str, query: &str, max: usize) -> Vec<Range<usize>> {
    if query.is_empty() {
        return Vec::new();
    }
    let folded = text.to_lowercase();
    let mut positions = text.char_indices();
    let mut current = positions.next();
    let mut folded_end = 0;
    let mut byte_end = 0;
    let mut result: Vec<Range<usize>> = Vec::new();
    for (start, hit) in folded.match_indices(query).take(max) {
        let mut byte_start = byte_end;
        while folded_end < start + hit.len() {
            let Some((offset, character)) = current.take() else {
                break;
            };
            if folded_end <= start {
                byte_start = offset;
            }
            folded_end += character.to_lowercase().map(char::len_utf8).sum::<usize>();
            byte_end = offset + character.len_utf8();
            current = positions.next();
        }
        if let Some(previous) = result.last_mut().filter(|range| range.end > byte_start) {
            previous.end = previous.end.max(byte_end);
        } else if byte_start < byte_end {
            result.push(byte_start..byte_end);
        }
    }
    result
}
