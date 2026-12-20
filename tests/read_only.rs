use std::{fs, path::Path};

use codex_session_manager::{
    session::{Filters, Scope, Sort},
    store,
    timeline::{self, MatchKind, Role},
};
use tempfile::tempdir;
use uuid::Uuid;

const THREAD: &str = "11111111-1111-4111-8111-111111111111";
const ROLLOUT: &str = "22222222-2222-4222-8222-222222222222";
const INDEX_ONLY: &str = "33333333-3333-4333-8333-333333333333";
const ARCHIVED: &str = "44444444-4444-4444-8444-444444444444";

fn record(kind: &str, milliseconds: &str, payload: serde_json::Value) -> String {
    serde_json::json!({"type": kind, "timestamp": format!("2026-12-20T08:00:00.{milliseconds}Z"), "payload": payload}).to_string()
}

fn message(role: &str, text: &str) -> String {
    record(
        "response_item",
        "090",
        serde_json::json!({ "type": "message", "role": role, "content": [{"type": "output_text", "text": text}]}),
    )
}

fn write(root: &Path, relative: &str, bytes: impl AsRef<[u8]>) {
    let path = root.join(relative);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, bytes).unwrap();
}

#[test]
fn discovers_current_and_legacy_rollouts_and_reads_indexes_without_mutating_them() {
    let root = tempdir().unwrap();
    let active_name =
        format!("sessions/2026/12/20/rollout-2026-12-20T08-00-00-{THREAD}_{ROLLOUT}.jsonl");
    let archived_name =
        format!("archived_sessions/rollout-2026-12-20T08-00-00-{ARCHIVED}.jsonl.zst");
    let active = message("user", "搜索正文：你好 Codex");
    let archived = message("assistant", "仅在归档里的表达式");
    let compressed = zstd::stream::encode_all(archived.as_bytes(), 1).unwrap();
    write(root.path(), &active_name, &active);
    write(root.path(), &format!("{active_name}.zst"), &compressed);
    write(root.path(), &archived_name, &compressed);
    let titles = format!(
        r#"{{"id":"{THREAD}","thread_name":"旧标题","updated_at":"2026-12-19T08:00:00Z"}}
{{"id":"{THREAD}","thread_name":"会话标题","updated_at":"2026-12-20T08:00:00Z"}}
{{"id":"{INDEX_ONLY}","thread_name":"只保留索引","updated_at":"2026-12-20T08:00:00Z"}}
"#
    );
    write(root.path(), "session_index.jsonl", &titles);
    write(
        root.path(),
        "history.jsonl",
        format!(r#"{{"session_id":"{INDEX_ONLY}","text":"历史摘要"}}"#),
    );

    let catalog = store::scan(root.path(), || false).unwrap();
    assert!(catalog.issues.can_identify_orphans());
    assert_eq!(catalog.sessions.len(), 3);
    let session = &catalog.sessions[0];
    assert_eq!(session.title, "会话标题");
    assert_eq!(session.rollouts.len(), 1);
    assert_eq!(session.rollouts[0].id, Uuid::parse_str(ROLLOUT).unwrap());
    assert!(!session.rollouts[0].compressed);
    assert!(catalog.sessions[1].rollouts.is_empty());
    let archive = &catalog.sessions[2];
    assert!(archive.rollouts[0].archived);
    let timeline =
        timeline::read(&catalog.root, archive, archive.rollouts.first(), || false).unwrap();
    assert_eq!(timeline.messages[0].body, "仅在归档里的表达式");

    let filters = Filters {
        sort: Sort::Title,
        ..Default::default()
    };
    assert_eq!(filters.candidates(&catalog.sessions).len(), 3);
    let found = timeline::search(
        &catalog.root,
        &catalog.sessions,
        vec![0, 1, 2],
        "你好 CODEX",
        Scope::All,
        || false,
    );
    assert_eq!(found.indices, vec![0]);
    assert_eq!(
        found.hits[&0].file.as_ref(),
        Some(&session.rollouts[0].path)
    );
    let found = timeline::search(
        &catalog.root,
        &catalog.sessions,
        vec![0, 1, 2],
        "归档里",
        Scope::Archived,
        || false,
    );
    assert_eq!(found.indices, vec![2]);
    assert_eq!(
        fs::read(root.path().join(&active_name)).unwrap(),
        active.as_bytes()
    );
    assert_eq!(
        fs::read(root.path().join(&archived_name)).unwrap(),
        compressed
    );
    assert_eq!(
        fs::read_to_string(root.path().join("session_index.jsonl")).unwrap(),
        titles
    );
}

#[test]
fn unified_search_returns_highlighted_title_id_summary_and_body_matches() {
    let root = tempdir().unwrap();
    let query = "匹配";
    let old_body = format!(
        "{}{}{}",
        "正文很长。".repeat(90),
        query,
        "后续内容。".repeat(90)
    );
    write(
        root.path(),
        &format!("sessions/2020/01/01/rollout-2020-01-01T08-00-00-{THREAD}.jsonl"),
        message("user", &old_body),
    );
    write(
        root.path(),
        "session_index.jsonl",
        format!(
            "{{\"id\":\"{ARCHIVED}\",\"thread_name\":\"标题匹配\",\"updated_at\":\"2020-01-01T08:00:00Z\"}}\n{{\"id\":\"{INDEX_ONLY}\",\"thread_name\":\"索引会话\"}}\n"
        ),
    );
    write(
        root.path(),
        "history.jsonl",
        format!("{{\"session_id\":\"{INDEX_ONLY}\",\"text\":\"历史里也能匹配\"}}"),
    );
    let catalog = store::scan(root.path(), || false).unwrap();
    let candidates = Filters::default().candidates(&catalog.sessions);
    assert_eq!(candidates.len(), 3);
    let result = timeline::search(
        &catalog.root,
        &catalog.sessions,
        candidates.clone(),
        query,
        Scope::All,
        || false,
    );
    assert_eq!(result.indices.len(), 3);
    assert_eq!(result.hits[&0].kind, MatchKind::Message(Role::User));
    assert_eq!(result.hits[&1].kind, MatchKind::History);
    assert_eq!(result.hits[&2].kind, MatchKind::Title);
    assert!(result.hits[&0].snippet.starts_with('…'));
    assert!(result.hits[&0].snippet.ends_with('…'));
    for index in result.indices {
        let hit = &result.hits[&index];
        assert_eq!(&hit.snippet[hit.highlight.clone()], query);
    }
    let by_id = timeline::search(
        &catalog.root,
        &catalog.sessions,
        candidates,
        "33333333",
        Scope::All,
        || false,
    );
    assert_eq!(by_id.indices, vec![1]);
    assert_eq!(by_id.hits[&1].kind, MatchKind::Id);
    assert_eq!(
        &by_id.hits[&1].snippet[by_id.hits[&1].highlight.clone()],
        "33333333"
    );
}

#[test]
fn deduplicates_different_record_sources_and_survives_an_appending_log() {
    let root = tempdir().unwrap();
    let event = record(
        "event_msg",
        "000",
        serde_json::json!({"type": "user_message", "message": "重复消息"}),
    );
    let response = message("user", "重复消息");
    let tool = record(
        "response_item",
        "900",
        serde_json::json!({ "type": "custom_tool_call", "name": "sample", "input": "工具专用词" }),
    );
    let output = record(
        "response_item",
        "900",
        serde_json::json!({ "type": "function_call_output", "output": {"result": "ok"} }),
    );
    let relative = format!("sessions/rollout-2026-12-20T08-00-00-{THREAD}.jsonl");
    let input = format!("{event}\n{response}\n{response}\n{tool}\n{output}\n{{\"type\":");
    write(root.path(), &relative, &input);
    let catalog = store::scan(root.path(), || false).unwrap();
    let session = &catalog.sessions[0];
    let preview =
        timeline::read(&catalog.root, session, session.rollouts.first(), || false).unwrap();
    assert_eq!(preview.invalid_lines, 1);
    assert_eq!(
        preview
            .messages
            .iter()
            .map(|message| message.role)
            .collect::<Vec<_>>(),
        vec![Role::User, Role::User, Role::ToolCall, Role::ToolOutput]
    );
    let results = timeline::search(
        &catalog.root,
        &catalog.sessions,
        vec![0],
        "工具专用词",
        Scope::All,
        || false,
    );
    assert!(results.indices.is_empty());
    assert_eq!(results.incomplete, 1);
    assert_eq!(
        fs::read_to_string(root.path().join(relative)).unwrap(),
        input
    );
}

#[test]
fn export_preserves_compressed_bytes_and_never_overwrites() {
    let root = tempdir().unwrap();
    let destination = tempdir().unwrap();
    let relative = format!("archived_sessions/rollout-2026-12-20T08-00-00-{THREAD}.jsonl.zst");
    let content =
        zstd::stream::encode_all(message("assistant", "保留原始格式").as_bytes(), 1).unwrap();
    write(root.path(), &relative, &content);
    let catalog = store::scan(root.path(), || false).unwrap();
    let file = &catalog.sessions[0].rollouts[0];
    let copy = destination.path().join("备份.jsonl.zst");
    assert_eq!(
        store::export(&catalog.root, file, &copy).unwrap(),
        content.len() as u64
    );
    assert_eq!(fs::read(&copy).unwrap(), content);
    assert!(store::export(&catalog.root, file, &copy).is_err());
    let protected = root.path().join("do-not-create.jsonl");
    assert!(store::export(&catalog.root, file, &protected).is_err());
    assert!(!protected.exists());
}

#[test]
fn maps_case_insensitive_highlights_back_to_valid_utf8() {
    let source = "前İ排 CODEx 后";
    let ranges = timeline::highlight_ranges(source, "codex");
    assert_eq!(&source[ranges[0].clone()], "CODEx");
    let ranges = timeline::highlight_ranges(source, "i");
    assert_eq!(&source[ranges[0].clone()], "İ");
    let ranges = timeline::highlight_ranges(source, "后");
    assert_eq!(&source[ranges[0].clone()], "后");
}
