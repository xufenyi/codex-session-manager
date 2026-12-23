use std::{
    env, fs,
    io::{self, BufReader, Read, Write},
    path::{Path, PathBuf},
    process::{Child, ChildStdin, Command, Stdio},
    sync::{
        Arc, Mutex,
        mpsc::{Receiver, RecvTimeoutError, sync_channel},
    },
    thread,
    time::{Duration, Instant},
};

use anyhow::{Context, Result, bail};
use serde::Deserialize;
use serde_json::{Value, json};
use uuid::Uuid;

use crate::{session::Session, store::visit_lines};

const RPC_TIMEOUT: Duration = Duration::from_secs(45);
const STARTUP_STDERR_LIMIT: usize = 4096;
const CODEX_EXE: &str = if cfg!(windows) { "codex.exe" } else { "codex" };

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Operation {
    Archive,
    Restore,
    Delete,
}

impl Operation {
    pub fn applies_to(self, session: &Session) -> bool {
        session.rollouts.iter().any(|file| match self {
            Self::Archive => !file.archived,
            Self::Restore => file.archived,
            Self::Delete => true,
        })
    }

    fn method(self) -> &'static str {
        match self {
            Self::Archive => "thread/archive",
            Self::Restore => "thread/unarchive",
            Self::Delete => "thread/delete",
        }
    }
}

#[derive(Debug)]
pub struct Target {
    pub id: Uuid,
    pub title: String,
    paths: Vec<PathBuf>,
}

impl Target {
    pub fn for_session(session: &Session, operation: Operation) -> Option<Self> {
        operation.applies_to(session).then(|| Self {
            id: session.id,
            title: session.title.clone(),
            paths: session
                .rollouts
                .iter()
                .map(|file| file.path.clone())
                .collect(),
        })
    }

    fn accepts_path(&self, path: &Path) -> bool {
        let plain = uncompressed_path(path);
        self.paths
            .iter()
            .any(|known| uncompressed_path(known) == plain)
    }
}

fn uncompressed_path(path: &Path) -> PathBuf {
    if path.extension().is_some_and(|ext| ext == "zst") {
        path.with_extension("")
    } else {
        path.to_path_buf()
    }
}

#[derive(Debug, PartialEq, Eq)]
pub struct Location {
    pub root: PathBuf,
    pub sqlite: PathBuf,
}

#[derive(Deserialize)]
struct LocalConfig {
    sqlite_home: Option<PathBuf>,
}

impl Location {
    pub fn resolve(root: &Path) -> Result<Self> {
        let root = root
            .canonicalize()
            .context("The Codex data directory is unavailable")?;
        let config_path = root.join("config.toml");
        let configured = match fs::read_to_string(config_path) {
            Ok(text) => {
                toml::from_str::<LocalConfig>(&text)
                    .map_err(|_| {
                        anyhow::anyhow!("Could not determine the SQLite directory from config.toml")
                    })?
                    .sqlite_home
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => None,
            Err(error) => return Err(error).context("Could not read the Codex config.toml"),
        };
        let live_root = env::var_os("CODEX_HOME")
            .filter(|path| !path.is_empty())
            .map(PathBuf::from)
            .or_else(|| dirs::home_dir().map(|home| home.join(".codex")))
            .and_then(|path| path.canonicalize().ok());
        let inherited = if live_root.as_ref() == Some(&root) {
            env::var_os("CODEX_SQLITE_HOME")
                .filter(|path| !path.is_empty())
                .map(PathBuf::from)
        } else {
            None
        };
        let path = configured.or(inherited).unwrap_or_else(|| root.clone());
        let sqlite = if path.is_absolute() {
            path
        } else {
            root.join(path)
        };
        let sqlite = sqlite.canonicalize().unwrap_or(sqlite);
        Ok(Self { root, sqlite })
    }
}

pub fn find_binary(selected: Option<&Path>) -> Result<PathBuf> {
    if let Some(selected) = selected {
        return resolve_binary(selected).with_context(|| {
            format!("Cannot use the selected Codex CLI ({})", selected.display())
        });
    }
    let mut folders = env::var_os("PATH")
        .as_ref()
        .map(|paths| env::split_paths(paths).collect())
        .unwrap_or_else(Vec::new);
    folders.extend(
        env::var_os("CODEX_INSTALL_DIR")
            .filter(|path| !path.is_empty())
            .map(PathBuf::from),
    );
    if cfg!(windows) {
        folders.extend(dirs::data_local_dir().map(|local| local.join("Programs/OpenAI/Codex/bin")));
    } else {
        folders.extend(dirs::home_dir().map(|home| home.join(".local/bin")));
    }
    for directory in folders
        .into_iter()
        .filter(|directory| directory.is_absolute())
    {
        if let Ok(binary) = resolve_binary(&directory.join(CODEX_EXE)) {
            return Ok(binary);
        }
        if let Some(binary) = npm_binary(&directory) {
            return Ok(binary);
        }
    }
    if !cfg!(windows) {
        let nvm = env::var_os("NVM_DIR")
            .filter(|path| !path.is_empty())
            .map(PathBuf::from)
            .or_else(|| dirs::home_dir().map(|home| home.join(".nvm")));
        if let Some(binary) = nvm
            .filter(|path| path.is_absolute())
            .and_then(|path| nvm_binary(&path))
        {
            return Ok(binary);
        }
    }
    bail!("Codex CLI was not found. Select its executable from the Codex CLI menu.")
}

fn resolve_binary(path: &Path) -> Result<PathBuf> {
    let path = path.canonicalize()?;
    if path.ends_with("@openai/codex/bin/codex.js") {
        let package_root = path
            .parent()
            .and_then(Path::parent)
            .expect("Codex npm package root");
        return npm_package_binary(package_root).with_context(|| {
            format!(
                "The Codex npm installation has no usable native binary for {} {}",
                env::consts::OS,
                env::consts::ARCH
            )
        });
    }
    executable(&path)
}

fn executable(path: &Path) -> Result<PathBuf> {
    let path = path.canonicalize()?;
    if !path.is_file() {
        bail!("Expected an executable file");
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if path.metadata()?.permissions().mode() & 0o111 == 0 {
            bail!("The file does not have execute permission");
        }
    }
    if cfg!(windows)
        && !path
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("exe"))
    {
        bail!(
            "Select the native codex.exe, such as the executable in the npm package's vendor directory"
        );
    }
    Ok(path)
}

fn npm_package_binary(package_root: &Path) -> Option<PathBuf> {
    let (platform, target) = match (env::consts::OS, env::consts::ARCH) {
        ("windows", "x86_64") => ("win32-x64", "x86_64-pc-windows-msvc"),
        ("windows", "aarch64") => ("win32-arm64", "aarch64-pc-windows-msvc"),
        ("macos", "x86_64") => ("darwin-x64", "x86_64-apple-darwin"),
        ("macos", "aarch64") => ("darwin-arm64", "aarch64-apple-darwin"),
        ("linux", "x86_64") => ("linux-x64", "x86_64-unknown-linux-musl"),
        ("linux", "aarch64") => ("linux-arm64", "aarch64-unknown-linux-musl"),
        _ => return None,
    };
    let package = format!("codex-{platform}");
    let scope = package_root.parent()?;
    [
        package_root.join("node_modules/@openai").join(&package),
        scope.join(&package),
        package_root.to_owned(),
    ]
    .into_iter()
    .find_map(|base| executable(&base.join("vendor").join(target).join("bin").join(CODEX_EXE)).ok())
}

fn npm_binary(directory: &Path) -> Option<PathBuf> {
    [
        "node_modules/@openai/codex",
        "../lib/node_modules/@openai/codex",
    ]
    .into_iter()
    .find_map(|relative| npm_package_binary(&directory.join(relative)))
}

fn nvm_binary(root: &Path) -> Option<PathBuf> {
    let default = fs::read_to_string(root.join("alias/default")).ok();
    let default = default
        .as_deref()
        .and_then(|value| node_version(value.trim().trim_start_matches('v')));
    let mut installations: Vec<_> = fs::read_dir(root.join("versions/node"))
        .ok()?
        .filter_map(|entry| {
            let path = entry.ok()?.path();
            let version = node_version(path.file_name()?.to_str()?.strip_prefix('v')?)?;
            let [major, minor, patch] = version.as_slice() else {
                return None;
            };
            Some(([*major, *minor, *patch], path))
        })
        .collect();
    installations.sort_unstable_by_key(|(version, _)| {
        let preferred = default
            .as_deref()
            .is_some_and(|prefix| version.starts_with(prefix));
        std::cmp::Reverse((preferred, *version))
    });
    installations.into_iter().find_map(|(_, path)| {
        let directory = path.join("bin");
        resolve_binary(&directory.join(CODEX_EXE))
            .ok()
            .or_else(|| npm_binary(&directory))
    })
}

fn node_version(value: &str) -> Option<Vec<u64>> {
    value
        .split('.')
        .map(|component| component.parse().ok())
        .collect()
}

#[derive(Debug)]
pub enum Outcome {
    Completed,
    Skipped(String),
    Failed(String),
    Uncertain(String),
    NotAttempted,
}

#[derive(Debug)]
pub struct ItemResult {
    pub id: Uuid,
    pub title: String,
    pub outcome: Outcome,
}

#[derive(Debug, Default)]
pub struct Report {
    pub items: Vec<ItemResult>,
}

pub fn execute(
    binary: &Path,
    location: &Location,
    operation: Operation,
    targets: Vec<Target>,
) -> Result<Report> {
    if &Location::resolve(&location.root)? != location {
        bail!("The Codex data or SQLite location changed. Review it again before continuing.");
    }
    let mut server = Server::start(binary, location)?;
    let mut report = Report::default();
    let mut stop = false;
    for target in targets {
        let outcome = if stop {
            Outcome::NotAttempted
        } else {
            apply(&mut server, location, operation, &target, &mut stop)
        };
        report.items.push(ItemResult {
            id: target.id,
            title: target.title,
            outcome,
        });
    }
    Ok(report)
}

#[derive(Deserialize)]
struct ThreadInfo {
    id: Uuid,
    path: Option<PathBuf>,
    status: ThreadStatus,
}

#[derive(Deserialize)]
struct ThreadStatus {
    #[serde(rename = "type")]
    kind: String,
}

#[derive(Deserialize)]
struct ThreadRead {
    thread: ThreadInfo,
}

fn apply(
    server: &mut Server,
    location: &Location,
    operation: Operation,
    target: &Target,
    stop: &mut bool,
) -> Outcome {
    let params = json!({"threadId": target.id});
    let data = match server.call("thread/read", &params) {
        Ok(data) => data,
        Err(RpcError::Rejected { message, .. }) => {
            if target
                .paths
                .iter()
                .all(|path| path.try_exists().is_ok_and(|exists| !exists))
            {
                return Outcome::Skipped("The previously listed logs are no longer present. The session may have been moved or removed by another operation.".into());
            }
            return Outcome::Failed(message);
        }
        Err(RpcError::Transport(error)) => {
            *stop = true;
            return Outcome::Failed(error);
        }
    };
    let Ok(ThreadRead { thread }) = serde_json::from_value::<ThreadRead>(data) else {
        return Outcome::Failed(
            "This Codex version did not return verifiable local session metadata.".into(),
        );
    };
    if thread.id != target.id {
        return Outcome::Failed("Codex returned a different session ID.".into());
    }
    if thread.status.kind == "active" {
        return Outcome::Skipped("This session is running in Codex.".into());
    }
    let Some(path) = thread.path else {
        return Outcome::Failed("Codex did not provide a local session path.".into());
    };
    // Some versions report the uncompressed name when only its .zst sibling exists.
    let resolved = path.canonicalize().or_else(|error| {
        if error.kind() == io::ErrorKind::NotFound
            && path.extension().is_some_and(|ext| ext == "jsonl")
        {
            path.with_extension("jsonl.zst").canonicalize()
        } else {
            Err(error)
        }
    });
    let Ok(path) = resolved else {
        return Outcome::Skipped("The session file changed since the last scan.".into());
    };
    let archived = path.starts_with(location.root.join("archived_sessions"));
    let active = path.starts_with(location.root.join("sessions"));
    if !(active || archived) {
        return Outcome::Failed("The runtime path is outside the selected session store.".into());
    }
    if (operation == Operation::Archive && archived) || (operation == Operation::Restore && active)
    {
        return Outcome::Skipped("The session is already in the requested state.".into());
    }
    if !target.accepts_path(&path) {
        return Outcome::Skipped(
            "The session by this ID now points to a different file. Rescan first.".into(),
        );
    }
    match server.call(operation.method(), &params) {
        Ok(_) => Outcome::Completed,
        Err(RpcError::Rejected { code, message }) => {
            if code == -32601 {
                *stop = true;
                return Outcome::Failed("This Codex CLI does not support the requested management action. Update Codex and retry.".into());
            }
            Outcome::Failed(message)
        }
        Err(RpcError::Transport(error)) => {
            *stop = true;
            Outcome::Uncertain(error)
        }
    }
}

enum RpcError {
    Rejected { code: i64, message: String },
    Transport(String),
}

impl std::fmt::Display for RpcError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Rejected { message, .. } | Self::Transport(message) => {
                formatter.write_str(message)
            }
        }
    }
}

struct Server {
    child: Child,
    input: Option<ChildStdin>,
    output: Receiver<Value>,
    request: u64,
}

impl Server {
    fn start(binary: &Path, location: &Location) -> Result<Self> {
        let sqlite = location
            .sqlite
            .to_str()
            .context("The SQLite path is not valid Unicode")?;
        let mut command = Command::new(binary);
        command
            .args([
                "app-server",
                "--listen",
                "stdio://",
                "-c",
                "analytics.enabled=false",
                "-c",
            ])
            .arg(format!("sqlite_home={}", serde_json::to_string(sqlite)?))
            .current_dir(&location.root)
            .env("CODEX_HOME", &location.root)
            .env("CODEX_SQLITE_HOME", &location.sqlite)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            command.creation_flags(0x0800_0000);
        }
        let mut child = command.spawn().with_context(|| {
            format!(
                "Could not start the local Codex App Server ({})",
                binary.display()
            )
        })?;
        let input = child.stdin.take().expect("Piped App Server input");
        let output = child.stdout.take().expect("Piped App Server output");
        let mut stderr = child.stderr.take().expect("Piped App Server stderr");
        let (sender, receiver) = sync_channel(32);
        let mut server = Self {
            child,
            input: Some(input),
            output: receiver,
            request: 0,
        };
        let stderr_tail = Arc::new(Mutex::new(Vec::new()));
        let captured = Arc::clone(&stderr_tail);
        let (stderr_done, stderr_drained) = sync_channel(1);
        thread::Builder::new()
            .name("codex-stderr".into())
            .spawn(move || {
                let mut buffer = [0; STARTUP_STDERR_LIMIT];
                while let Ok(count @ 1..) = stderr.read(&mut buffer) {
                    let mut tail = captured.lock().expect("Codex stderr buffer");
                    let discard = (tail.len() + count).saturating_sub(STARTUP_STDERR_LIMIT);
                    tail.drain(..discard);
                    tail.extend_from_slice(&buffer[..count]);
                }
                let _ = stderr_done.send(());
            })?;
        thread::Builder::new()
            .name("codex-stdio".into())
            .spawn(move || {
                let _ = visit_lines(
                    BufReader::new(output),
                    || false,
                    |line| {
                        let Some(value) =
                            line.and_then(|bytes| serde_json::from_slice::<Value>(bytes).ok())
                        else {
                            return true;
                        };
                        if value.get("id").is_none() {
                            return true;
                        }
                        sender.send(value).is_ok()
                    },
                );
            })?;
        let client = json!({"clientInfo": {
            "name": "codex_session_manager",
            "title": "Codex Session Manager",
            "version": env!("CARGO_PKG_VERSION"),
        }});
        let initialized = server.call("initialize", &client).map_err(|error| {
            let stderr_closed = stderr_drained
                .recv_timeout(Duration::from_millis(100))
                .is_ok();
            let mut details = format!("Could not initialize Codex ({}): {error}", binary.display());
            for attempt in 0..=4 {
                match server.child.try_wait() {
                    Ok(Some(status)) => {
                        details.push_str(&format!(" Process status: {status}."));
                        break;
                    }
                    Ok(None) if stderr_closed && attempt < 4 => {
                        thread::sleep(Duration::from_millis(5))
                    }
                    _ => break,
                }
            }
            let tail = stderr_tail.lock().expect("Codex stderr buffer");
            let stderr: String = String::from_utf8_lossy(&tail)
                .chars()
                .filter(|character| !character.is_control() || matches!(character, '\n' | '\t'))
                .collect();
            if !stderr.trim().is_empty() {
                details.push_str(&format!("\n{}", stderr.trim()));
            }
            anyhow::anyhow!(details)
        })?;
        let reported = initialized
            .get("codexHome")
            .and_then(Value::as_str)
            .and_then(|path| Path::new(path).canonicalize().ok());
        if reported.as_ref() != Some(&location.root) {
            bail!("The App Server did not confirm the selected CODEX_HOME directory.");
        }
        server.send(&json!({"method": "initialized"}))?;
        Ok(server)
    }

    fn send(&mut self, value: &Value) -> Result<()> {
        let input = self
            .input
            .as_mut()
            .context("Codex App Server input is closed")?;
        let mut bytes = serde_json::to_vec(value)?;
        bytes.push(b'\n');
        input.write_all(&bytes)?;
        input.flush()?;
        Ok(())
    }

    fn call(&mut self, method: &str, params: &Value) -> std::result::Result<Value, RpcError> {
        self.request += 1;
        let request = self.request;
        self.send(&json!({"id": request, "method": method, "params": params}))
            .map_err(|error| RpcError::Transport(error.to_string()))?;
        let deadline = Instant::now() + RPC_TIMEOUT;
        loop {
            let value = self
                .output
                .recv_timeout(deadline.saturating_duration_since(Instant::now()))
                .map_err(|error| {
                    let problem = match error {
                        RecvTimeoutError::Timeout => "Codex App Server timed out",
                        RecvTimeoutError::Disconnected => "Codex App Server closed its connection",
                    };
                    RpcError::Transport(format!("{problem} ({method})."))
                })?;
            if value.get("method").is_some() {
                // This client never approves server-initiated requests.
                self.send(&json!({"id": value["id"], "error": {"code": -32601, "message": "Unsupported client request"}}))
                    .map_err(|error| RpcError::Transport(error.to_string()))?;
                continue;
            }
            if value.get("id").and_then(Value::as_u64) != Some(request) {
                continue;
            }
            if let Some(error) = value.get("error") {
                return Err(RpcError::Rejected {
                    code: error
                        .get("code")
                        .and_then(Value::as_i64)
                        .unwrap_or_default(),
                    message: error
                        .get("message")
                        .and_then(Value::as_str)
                        .unwrap_or("Codex rejected the request.")
                        .chars()
                        .take(600)
                        .collect(),
                });
            }
            return value.get("result").cloned().ok_or_else(|| {
                RpcError::Transport("Codex returned a response without a result.".into())
            });
        }
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.input.take();
        // Give Codex a moment to finish its stdio shutdown and release any locks.
        for _ in 0..10 {
            if matches!(self.child.try_wait(), Ok(Some(_))) {
                return;
            }
            thread::sleep(Duration::from_millis(20));
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::{PermissionsExt, symlink};

    fn write_executable(path: &Path, body: &str) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, body).unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
    }

    #[test]
    fn resolves_npm_symlink_and_checks_the_native_package() {
        let root = tempfile::tempdir().unwrap();
        let package = root.path().join("lib/node_modules/@openai/codex");
        let script = package.join("bin/codex.js");
        let entry = root.path().join("bin/codex");
        write_executable(&script, "#!/usr/bin/env node\n");
        fs::create_dir(entry.parent().unwrap()).unwrap();
        symlink(&script, &entry).unwrap();
        let error = find_binary(Some(&entry)).unwrap_err();
        assert!(format!("{error:#}").contains("no usable native binary"));

        let (platform, target) = match (env::consts::OS, env::consts::ARCH) {
            ("macos", "aarch64") => ("darwin-arm64", "aarch64-apple-darwin"),
            ("macos", "x86_64") => ("darwin-x64", "x86_64-apple-darwin"),
            ("linux", "aarch64") => ("linux-arm64", "aarch64-unknown-linux-musl"),
            ("linux", "x86_64") => ("linux-x64", "x86_64-unknown-linux-musl"),
            _ => return,
        };
        let binary = package.join(format!(
            "node_modules/@openai/codex-{platform}/vendor/{target}/bin/codex"
        ));
        write_executable(&binary, "");
        let expected = binary.canonicalize().unwrap();
        assert_eq!(find_binary(Some(&entry)).unwrap(), expected);
        assert_eq!(find_binary(Some(&script)).unwrap(), expected);
        assert_eq!(find_binary(Some(&binary)).unwrap(), expected);
        assert_eq!(npm_binary(entry.parent().unwrap()).unwrap(), expected);
    }

    #[test]
    fn nvm_prefers_numeric_default_then_latest_usable_installation() {
        let nvm = tempfile::tempdir().unwrap();
        let older = nvm.path().join("versions/node/v9.20.0/bin/codex");
        let newer = nvm.path().join("versions/node/v22.3.0/bin/codex");
        let missing = nvm.path().join("versions/node/v24.0.0/bin");
        write_executable(&older, "");
        write_executable(&newer, "");
        fs::create_dir_all(missing).unwrap();
        let alias = nvm.path().join("alias/default");
        fs::create_dir(alias.parent().unwrap()).unwrap();
        fs::write(&alias, "9\n").unwrap();
        assert_eq!(
            nvm_binary(nvm.path()).unwrap(),
            older.canonicalize().unwrap()
        );
        fs::write(&alias, "lts/*\n").unwrap();
        assert_eq!(
            nvm_binary(nvm.path()).unwrap(),
            newer.canonicalize().unwrap()
        );
    }

    #[test]
    fn initialize_failure_includes_child_stderr_and_exit_status() {
        let root = tempfile::tempdir().unwrap();
        let binary = root.path().join("codex");
        write_executable(
            &binary,
            "#!/bin/sh\nread -r request\nprintf 'env: node: No such file or directory\\n' >&2\nexit 127\n",
        );
        let location = Location::resolve(root.path()).unwrap();
        let error = execute(&binary, &location, Operation::Delete, Vec::new()).unwrap_err();
        let message = format!("{error:#}");
        assert!(message.contains("Could not initialize Codex"), "{message}");
        assert!(message.contains("127"), "{message}");
        assert!(
            message.contains("env: node: No such file or directory"),
            "{message}"
        );
    }
}
