//! Process-level coverage for file-backed runtime secrets.

use std::io::Write as _;
use std::path::Path;
use std::process::{Command, Output, Stdio};

const LOCAL_ONLY_SERVER_URL: &str = "http://127.0.0.1:1";
const TEST_BEARER: &str = "synthetic-routine-token";
const TEST_PROMPT: &str = "synthetic secret-file hook event";

fn run_with_stdin(command: &mut Command, input: &str) -> Output {
    let mut child = command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(input.as_bytes())
        .unwrap();
    child.wait_with_output().unwrap()
}

fn command_with_data_dir(data_dir: &Path) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_ai-memory"));
    command
        .arg("--data-dir")
        .arg(data_dir)
        .arg("generate-auth-token")
        .env_remove("AI_MEMORY_AUTH_TOKEN")
        .env_remove("AI_MEMORY_AUTH_TOKEN_FILE")
        .env_remove("AI_MEMORY_TOKEN_PEPPER_FILE");
    command
}

fn hook_command(root: &Path, secret_path: &Path, check_capture: bool) -> Command {
    let repo = root.join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    std::fs::write(
        repo.join(".ai-memory.toml"),
        "workspace = \"secret-file-test\"\nproject = \"secret-file-test\"\n",
    )
    .unwrap();

    let mut command = crate::e2e_support::hermetic(env!("CARGO_BIN_EXE_ai-memory"));
    for key in [
        "HTTP_PROXY",
        "HTTPS_PROXY",
        "ALL_PROXY",
        "http_proxy",
        "https_proxy",
        "all_proxy",
    ] {
        command.env_remove(key);
    }
    command
        .arg("--data-dir")
        .arg(root.join("data"))
        .args([
            "hook",
            "--event",
            "user-prompt",
            "--agent",
            "claude-code",
            "--server-url",
            LOCAL_ONLY_SERVER_URL,
            "--capture-mode",
            "allowlist",
        ])
        .current_dir(repo)
        .env("AI_MEMORY_HOME", root)
        .env("HOME", root)
        .env("USERPROFILE", root)
        .env("AI_MEMORY_AUTH_TOKEN_FILE", secret_path)
        .env("NO_PROXY", "127.0.0.1,localhost");
    if check_capture {
        command.arg("--check-capture");
    }
    command
}

fn run_hook(root: &Path, secret_path: &Path, check_capture: bool) -> Output {
    let cwd = root.join("repo");
    let payload = serde_json::json!({
        "cwd": cwd.to_string_lossy(),
        "prompt": TEST_PROMPT,
    })
    .to_string();
    run_with_stdin(
        &mut hook_command(root, secret_path, check_capture),
        &payload,
    )
}

fn spooled_entries(root: &Path) -> Vec<serde_json::Value> {
    let Ok(files) = std::fs::read_dir(root.join("data").join("hook-spool")) else {
        return Vec::new();
    };
    files
        .flatten()
        .filter(|entry| entry.path().extension().is_some_and(|ext| ext == "json"))
        .map(|entry| serde_json::from_slice(&std::fs::read(entry.path()).unwrap()).unwrap())
        .collect()
}

fn run_empty_hook_drainer(data_dir: &Path, input: &str) -> Output {
    let mut command = crate::e2e_support::hermetic(env!("CARGO_BIN_EXE_ai-memory"));
    command
        .arg("--data-dir")
        .arg(data_dir)
        .args(["hook-drain", "--auth-token-stdin"]);
    run_with_stdin(&mut command, input)
}

#[test]
fn process_secret_files_pass_through_the_single_config_loader() {
    let tmp = tempfile::tempdir().unwrap();
    let bearer_path = tmp.path().join("bearer");
    let pepper_path = tmp.path().join("pepper");
    std::fs::write(&bearer_path, "routine-token\n").unwrap();
    std::fs::write(&pepper_path, "pepper-value\n").unwrap();

    let output = command_with_data_dir(tmp.path())
        .env("AI_MEMORY_AUTH_TOKEN_FILE", &bearer_path)
        .env("AI_MEMORY_TOKEN_PEPPER_FILE", &pepper_path)
        .output()
        .unwrap();

    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert_eq!(stdout.trim().len(), 64);
    assert!(!stdout.contains("routine-token"));
    assert!(!stdout.contains("pepper-value"));
}

#[test]
fn process_rejects_direct_and_file_bearer_sources_together() {
    let tmp = tempfile::tempdir().unwrap();
    let bearer_path = tmp.path().join("bearer");
    std::fs::write(&bearer_path, "file-token\n").unwrap();

    let output = command_with_data_dir(tmp.path())
        .env("AI_MEMORY_AUTH_TOKEN", "direct-token")
        .env("AI_MEMORY_AUTH_TOKEN_FILE", &bearer_path)
        .output()
        .unwrap();

    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("supplied both directly and through a secret file"),
        "unexpected stderr: {stderr}"
    );
    assert!(!stderr.contains("direct-token"));
    assert!(!stderr.contains("file-token"));
}

#[test]
fn hook_enqueue_uses_a_file_bearer_without_echoing_it() {
    let tmp = tempfile::tempdir().unwrap();
    let bearer_path = tmp.path().join("bearer");
    std::fs::write(&bearer_path, format!("{TEST_BEARER}\n")).unwrap();

    let output = run_hook(tmp.path(), &bearer_path, false);
    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(output.stdout, b"{}\n");
    assert!(!String::from_utf8_lossy(&output.stdout).contains(TEST_BEARER));
    assert!(!String::from_utf8_lossy(&output.stderr).contains(TEST_BEARER));

    let entries = spooled_entries(tmp.path());
    assert_eq!(
        entries.len(),
        1,
        "the permitted hook event must be enqueued"
    );
    assert_eq!(entries[0]["token"], TEST_BEARER);
    assert_eq!(entries[0]["auth_mode"], "static");
    assert!(
        entries[0]["url"]
            .as_str()
            .unwrap()
            .starts_with(LOCAL_ONLY_SERVER_URL)
    );
    assert!(entries[0]["body"].as_str().unwrap().contains(TEST_PROMPT));
}

#[test]
fn hook_enqueue_rejects_a_missing_secret_file_without_echoing_it() {
    let tmp = tempfile::tempdir().unwrap();
    let missing_path = tmp.path().join("missing-secret");

    let output = run_hook(tmp.path(), &missing_path, false);
    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("hook bearer token"),
        "unexpected stderr: {stderr}"
    );
    assert!(!stderr.contains(TEST_BEARER));
    assert!(spooled_entries(tmp.path()).is_empty());
}

#[test]
fn hook_check_capture_is_offline_and_does_not_read_a_missing_secret_file() {
    let tmp = tempfile::tempdir().unwrap();
    let missing_path = tmp.path().join("missing-secret");

    let output = run_hook(tmp.path(), &missing_path, true);
    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["capture_mode"], "allowlist");
    assert_eq!(report["policy_admits_capture"], true);
    assert_eq!(report["scope_resolution"], "explicit");
    assert!(spooled_entries(tmp.path()).is_empty());
}

#[test]
fn hidden_drainer_accepts_its_bearer_over_stdin() {
    let tmp = tempfile::tempdir().unwrap();
    let output = run_empty_hook_drainer(tmp.path(), "runtime-secret\n");
    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(!String::from_utf8_lossy(&output.stdout).contains("runtime-secret"));
    assert!(!String::from_utf8_lossy(&output.stderr).contains("runtime-secret"));
}

#[test]
fn hidden_drainer_rejects_empty_stdin_before_spool_processing() {
    let tmp = tempfile::tempdir().unwrap();
    let output = run_empty_hook_drainer(tmp.path(), "\n");
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("secret is empty"));
}
