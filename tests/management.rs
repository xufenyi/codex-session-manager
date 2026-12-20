use std::{
    fs,
    path::{Path, PathBuf},
};

use codex_session_manager::{
    management::{self, Location, Operation, Outcome, Target},
    store::{self, Catalog},
};
use serde_json::json;
use tempfile::tempdir;
use uuid::Uuid;

const ID_ONE: &str = "11111111-1111-4111-8111-111111111111";
const ID_TWO: &str = "22222222-2222-4222-8222-222222222222";

fn fixture(root: &Path, id: &str) -> PathBuf {
    let path = root
        .join("sessions/2026/12/20")
        .join(format!("rollout-2026-12-20T08-00-00-{id}.jsonl"));
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    let stamp = "2026-12-20T08:00:00Z";
    let record = json!({"timestamp": stamp, "type": "session_meta", "payload": {
        "id": id, "timestamp": stamp, "cwd": root, "originator": "codex_cli_rs",
        "cli_version": "0.177.3", "source": "cli", "model_provider": "openai"
    }});
    fs::write(&path, format!("{record}\n")).unwrap();
    path
}

fn targets(catalog: &Catalog, operation: Operation) -> Vec<Target> {
    catalog
        .sessions
        .iter()
        .filter_map(|session| Target::for_session(session, operation))
        .collect()
}

#[test]
fn resolves_explicit_sqlite_config_without_changing_it() {
    let directory = tempdir().unwrap();
    let file = directory.path().join("config.toml");
    let config = "sqlite_home = 'custom-db'\n";
    fs::write(&file, config).unwrap();
    let location = Location::resolve(directory.path()).unwrap();
    assert_eq!(location.sqlite, location.root.join("custom-db"));
    assert_eq!(fs::read_to_string(file).unwrap(), config);
    assert!(!location.sqlite.exists());
}

#[test]
fn scopes_management_targets_and_excludes_index_only_entries() {
    let directory = tempdir().unwrap();
    fixture(directory.path(), ID_ONE);
    let other = fixture(directory.path(), ID_TWO);
    let archived = directory.path().join("archived_sessions");
    fs::create_dir(&archived).unwrap();
    fs::rename(&other, archived.join(other.file_name().unwrap())).unwrap();
    fs::write(
        directory.path().join("session_index.jsonl"),
        "{\"id\":\"33333333-3333-4333-8333-333333333333\",\"thread_name\":\"Index entry\"}\n",
    )
    .unwrap();
    let catalog = store::scan(directory.path(), || false).unwrap();
    assert_eq!(
        targets(&catalog, Operation::Archive)[0].id,
        Uuid::parse_str(ID_ONE).unwrap()
    );
    assert_eq!(
        targets(&catalog, Operation::Restore)[0].id,
        Uuid::parse_str(ID_TWO).unwrap()
    );
    assert_eq!(targets(&catalog, Operation::Archive).len(), 1);
    assert_eq!(targets(&catalog, Operation::Restore).len(), 1);
    assert_eq!(targets(&catalog, Operation::Delete).len(), 2);
}

#[test]
#[ignore = "requires an installed native Codex CLI and only edits temporary test data"]
fn real_codex_can_archive_restore_and_delete_in_an_isolated_store() {
    let binary = management::find_binary(
        std::env::var_os("CODEX_MANAGER_TEST_EXE")
            .as_deref()
            .map(Path::new),
    )
    .unwrap();
    let directory = tempdir().unwrap();
    let other_directory = tempdir().unwrap();
    let other_path = fixture(other_directory.path(), ID_ONE);
    let other_contents = fs::read(&other_path).unwrap();
    let original = fixture(directory.path(), ID_ONE);
    let two = fixture(directory.path(), ID_TWO);
    let location = Location::resolve(directory.path()).unwrap();
    let mut catalog = store::scan(&location.root, || false).unwrap();
    let one = original.with_file_name(format!("rollout-2026-12-20T08-01-00-{ID_ONE}.jsonl"));
    fs::rename(&original, &one).unwrap();
    let stale = targets(&catalog, Operation::Archive)
        .into_iter()
        .take(1)
        .collect();
    let report = management::execute(&binary, &location, Operation::Archive, stale).unwrap();
    assert!(
        matches!(report.items[0].outcome, Outcome::Skipped(_)),
        "{report:?}"
    );
    assert!(one.exists());
    catalog = store::scan(&location.root, || false).unwrap();
    for operation in [Operation::Archive, Operation::Restore, Operation::Delete] {
        let report =
            management::execute(&binary, &location, operation, targets(&catalog, operation))
                .unwrap();
        assert_eq!(report.items.len(), 2);
        assert!(
            report
                .items
                .iter()
                .all(|item| matches!(item.outcome, Outcome::Completed)),
            "{report:?}"
        );
        catalog = store::scan(&location.root, || false).unwrap();
        match operation {
            Operation::Archive => {
                assert!(!one.exists() && !two.exists());
                assert!(
                    catalog
                        .sessions
                        .iter()
                        .all(|session| session.rollouts.len() == 1 && session.rollouts[0].archived)
                );
            }
            Operation::Restore => {
                assert!(one.exists() && two.exists());
                assert!(
                    catalog
                        .sessions
                        .iter()
                        .all(|session| !session.rollouts[0].archived)
                );
            }
            Operation::Delete => assert!(
                catalog
                    .sessions
                    .iter()
                    .all(|session| session.rollouts.is_empty())
            ),
        }
        assert_eq!(fs::read(&other_path).unwrap(), other_contents);
    }
}
