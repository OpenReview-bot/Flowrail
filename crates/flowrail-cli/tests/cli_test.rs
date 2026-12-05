use std::path::PathBuf;
use std::process::Command;

#[test]
fn test_cli_help() {
    let output = Command::new(env!("CARGO_BIN_EXE_flowrail"))
        .arg("--help")
        .output()
        .expect("flowrail binary should run");

    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("flowrail") || stdout.contains("Deterministic"));
    assert!(stdout.contains("search"));
    assert!(stdout.contains("grep"));
    assert!(stdout.contains("slice"));
    assert!(stdout.contains("mcp"));
    assert!(stdout.contains("doctor"));
}

#[test]
fn test_cli_doctor() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .to_path_buf();

    let output = Command::new(env!("CARGO_BIN_EXE_flowrail"))
        .arg("--workspace")
        .arg(root.to_str().unwrap())
        .arg("doctor")
        .output()
        .expect("flowrail doctor should run");

    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("Flowrail System Doctor"));
    assert!(stdout.contains("Semantic Nodes"));
    assert!(stdout.contains("Fuzzy Search & Frecency Engine: Ready"));
}

#[test]
fn test_cli_search_and_grep() {
    let fixture_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .join("fixtures/sample-ts-ecommerce");

    // 1. Search
    let search_out = Command::new(env!("CARGO_BIN_EXE_flowrail"))
        .arg("--workspace")
        .arg(fixture_dir.to_str().unwrap())
        .arg("search")
        .arg("checkout")
        .output()
        .expect("flowrail search should run");

    assert!(search_out.status.success());
    let search_stdout = String::from_utf8_lossy(&search_out.stdout);
    assert!(search_stdout.contains("CheckoutController"));

    // 2. Grep
    let grep_out = Command::new(env!("CARGO_BIN_EXE_flowrail"))
        .arg("--workspace")
        .arg(fixture_dir.to_str().unwrap())
        .arg("grep")
        .arg("Invoice")
        .output()
        .expect("flowrail grep should run");

    assert!(grep_out.status.success());
    let grep_stdout = String::from_utf8_lossy(&grep_out.stdout);
    assert!(grep_stdout.contains("InvoiceGenerator") && grep_stdout.contains("matches in"));
}

#[test]
fn test_cli_demo() {
    let output = Command::new(env!("CARGO_BIN_EXE_flowrail"))
        .arg("demo")
        .output()
        .expect("flowrail demo should run");

    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("Flowrail Deterministic State-Machine Demo"));
    assert!(stdout.contains("Building Semantic Graph"));
    assert!(stdout.contains("Discovering Entrypoint Gates"));
    assert!(stdout.contains("Slicing Top-Down Read Corridor"));
    assert!(stdout.contains("Slicing Bottom-Up Mutation Plan"));
    assert!(stdout.contains("Flowrail Demo Completed Successfully"));
}

struct TempDirGuard(std::path::PathBuf);

impl TempDirGuard {
    fn new(prefix: &str) -> Self {
        let path = std::env::temp_dir().join(format!(
            "{}_{}_{}",
            prefix,
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).unwrap();
        Self(path)
    }

    fn path(&self) -> &std::path::Path {
        &self.0
    }
}

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn test_cli_init() {
    let guard = TempDirGuard::new("flowrail_init_test");
    let temp_dir = guard.path();

    let output = Command::new(env!("CARGO_BIN_EXE_flowrail"))
        .arg("--workspace")
        .arg(temp_dir.to_str().unwrap())
        .arg("init")
        .arg("--target")
        .arg("all")
        .arg("--force")
        .output()
        .expect("flowrail init should run");

    assert!(output.status.success());
    assert!(temp_dir.join(".flowrail/mcp.json").exists());
    assert!(temp_dir.join(".cursor/mcp.json").exists());
    assert!(temp_dir.join(".cursor/rules/flowrail.mdc").exists());
    assert!(temp_dir.join(".mcp.json").exists());
    assert!(temp_dir.join(".claude/CLAUDE.md").exists());
    assert!(temp_dir.join(".codex/config.toml").exists());
    assert!(temp_dir.join(".codex/rules.md").exists());
    assert!(temp_dir.join(".opencode/opencode.json").exists());
    assert!(temp_dir.join(".windsurf/mcp_config.json").exists());
    assert!(temp_dir.join(".zed/settings.json").exists());
    assert!(temp_dir.join(".vscode/mcp.json").exists());
    assert!(temp_dir.join("mcp_config.json").exists());
}

// Minimal TOML basic-string array parser: just enough to verify the
// generated Codex config round-trips its `args` values exactly.
fn parse_toml_args(config: &str) -> Vec<String> {
    let start = config.find("args = [").expect("args array present") + "args = [".len();
    let mut chars = config[start..].chars().peekable();
    let mut values = Vec::new();
    loop {
        match chars.next() {
            Some(']') | None => break,
            Some('"') => {
                let mut value = String::new();
                loop {
                    match chars.next().expect("unterminated TOML string") {
                        '"' => break,
                        '\\' => match chars.next().expect("unterminated escape") {
                            'b' => value.push('\u{8}'),
                            't' => value.push('\t'),
                            'n' => value.push('\n'),
                            'f' => value.push('\u{c}'),
                            'r' => value.push('\r'),
                            '"' => value.push('"'),
                            '\\' => value.push('\\'),
                            kind @ ('u' | 'U') => {
                                let digits = if kind == 'u' { 4 } else { 8 };
                                let hex: String = chars.by_ref().take(digits).collect();
                                let code = u32::from_str_radix(&hex, 16)
                                    .unwrap_or_else(|_| panic!("invalid hex escape: {hex}"));
                                value.push(
                                    char::from_u32(code)
                                        .unwrap_or_else(|| panic!("invalid code point: {code}")),
                                );
                            }
                            other => panic!("invalid TOML escape: \\{other}"),
                        },
                        c => value.push(c),
                    }
                }
                values.push(value);
            }
            Some(c) if c == ',' || c.is_whitespace() => {}
            Some(other) => panic!("unexpected character in args array: {other}"),
        }
    }
    values
}

#[test]
fn test_cli_init_codex_config_round_trips_workspace_path() {
    for name in [
        "plain-workspace",
        "quo\"ted",
        "back\\slash",
        "C:\\Users\\test",
        "ünïcode مساحة",
    ] {
        let guard = TempDirGuard::new("flowrail_codex_escape");
        let ws = guard.path().join(name);
        std::fs::create_dir_all(&ws).unwrap();

        let output = Command::new(env!("CARGO_BIN_EXE_flowrail"))
            .arg("--workspace")
            .arg(&ws)
            .arg("init")
            .arg("--target")
            .arg("codex")
            .arg("--force")
            .output()
            .expect("flowrail init should run");
        assert!(
            output.status.success(),
            "init failed for workspace name {name:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );

        let config = std::fs::read_to_string(ws.join(".codex/config.toml")).unwrap();
        let expected = std::fs::canonicalize(&ws)
            .unwrap()
            .to_string_lossy()
            .to_string();
        assert_eq!(
            parse_toml_args(&config),
            vec!["--workspace".to_string(), expected, "mcp".to_string()],
            "workspace path did not round-trip for dir name {name:?}"
        );
    }
}

#[test]
fn test_cli_init_rejects_unknown_target() {
    let guard = TempDirGuard::new("flowrail_init_bad_target");
    let temp_dir = guard.path();

    let output = Command::new(env!("CARGO_BIN_EXE_flowrail"))
        .arg("--workspace")
        .arg(temp_dir.to_str().unwrap())
        .arg("init")
        .arg("--target")
        .arg("typo")
        .output()
        .expect("flowrail init should run");

    assert!(!output.status.success(), "unknown target must fail");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("cursor") && stderr.contains("antigravity"),
        "error must list valid targets, got: {}",
        stderr
    );
    assert_eq!(
        std::fs::read_dir(temp_dir).unwrap().count(),
        0,
        "unknown target must leave the workspace untouched"
    );
}

#[test]
fn test_cli_init_supported_targets() {
    let cases: [(&str, &str); 9] = [
        ("cursor", ".cursor/mcp.json"),
        ("claude", ".mcp.json"),
        ("codex", ".codex/config.toml"),
        ("opencode", ".opencode/opencode.json"),
        ("windsurf", ".windsurf/mcp_config.json"),
        ("zed", ".zed/settings.json"),
        ("vscode", ".vscode/mcp.json"),
        ("antigravity", "mcp_config.json"),
        ("all", ".flowrail/mcp.json"),
    ];

    for (target, expected_file) in cases {
        let guard = TempDirGuard::new("flowrail_init_target");
        let temp_dir = guard.path();

        let output = Command::new(env!("CARGO_BIN_EXE_flowrail"))
            .arg("--workspace")
            .arg(temp_dir.to_str().unwrap())
            .arg("init")
            .arg("--target")
            .arg(target)
            .output()
            .expect("flowrail init should run");

        assert!(
            output.status.success(),
            "target '{}' must initialize: {}",
            target,
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(
            temp_dir.join(expected_file).exists(),
            "target '{}' must create {}",
            target,
            expected_file
        );
    }
}

#[test]
fn test_cli_artifact_lifecycle() {
    let fixture_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .join("fixtures/sample-ts-ecommerce");

    let guard = TempDirGuard::new("flowrail_art_cli");
    let temp_workspace = guard.path().to_path_buf();

    // Copy fixture files into temp workspace
    let copy_status = Command::new("cp")
        .arg("-R")
        .arg(format!("{}/", fixture_dir.to_str().unwrap()))
        .arg(temp_workspace.to_str().unwrap())
        .status()
        .expect("Copy fixture files");
    assert!(copy_status.success());

    let entry = "src/modules/checkout/checkout.controller.ts#CheckoutController";

    // 1. Slice with --artifact
    let slice_out = Command::new(env!("CARGO_BIN_EXE_flowrail"))
        .arg("--workspace")
        .arg(temp_workspace.to_str().unwrap())
        .arg("slice")
        .arg("--entry")
        .arg(entry)
        .arg("--artifact")
        .output()
        .expect("flowrail slice --artifact should run");

    assert!(slice_out.status.success());
    let slice_stdout = String::from_utf8_lossy(&slice_out.stdout);
    assert!(slice_stdout.contains("\"schema_version\": \"flowrail.artifact.v1\""));
    assert!(slice_stdout.contains("\"headline_action\""));

    let latest_art_file = temp_workspace.join(".flowrail/artifacts/latest.json");
    assert!(latest_art_file.exists(), "latest.json must be generated");

    // 2. Artifact show
    let show_out = Command::new(env!("CARGO_BIN_EXE_flowrail"))
        .arg("--workspace")
        .arg(temp_workspace.to_str().unwrap())
        .arg("artifact")
        .arg("show")
        .output()
        .expect("flowrail artifact show should run");

    assert!(show_out.status.success());
    let show_stdout = String::from_utf8_lossy(&show_out.stdout);
    assert!(show_stdout.contains("flowrail.artifact.v1"));

    // 3. Artifact list
    let list_out = Command::new(env!("CARGO_BIN_EXE_flowrail"))
        .arg("--workspace")
        .arg(temp_workspace.to_str().unwrap())
        .arg("artifact")
        .arg("list")
        .output()
        .expect("flowrail artifact list should run");

    assert!(list_out.status.success());
    let list_stdout = String::from_utf8_lossy(&list_out.stdout);
    assert!(list_stdout.contains("Flowrail Generated Artifacts"));

    // 4. Artifact validate
    let val_out = Command::new(env!("CARGO_BIN_EXE_flowrail"))
        .arg("--workspace")
        .arg(temp_workspace.to_str().unwrap())
        .arg("artifact")
        .arg("validate")
        .arg("--file")
        .arg(latest_art_file.to_str().unwrap())
        .output()
        .expect("flowrail artifact validate should run");

    assert!(val_out.status.success());
    let val_stdout = String::from_utf8_lossy(&val_out.stdout);
    assert!(val_stdout.contains("Validation PASSED"));
    assert!(val_stdout.contains("Zero Hallucination"));
    assert!(val_stdout.contains("ADHD Constraints"));
    assert!(val_stdout.contains("Anti-Slop Discipline"));
}

#[test]
fn test_cli_slice_rejects_invalid_intent() {
    let fixture_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .join("fixtures/sample-ts-ecommerce");

    let output = Command::new(env!("CARGO_BIN_EXE_flowrail"))
        .arg("--workspace")
        .arg(fixture_dir.to_str().unwrap())
        .arg("slice")
        .arg("--entry")
        .arg("src/modules/checkout/checkout.controller.ts#CheckoutController")
        .arg("--intent")
        .arg("EDIT_FLOW")
        .output()
        .expect("flowrail slice should run");

    assert!(!output.status.success(), "unknown intent must fail");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("Invalid intent 'EDIT_FLOW'"),
        "expected invalid intent error, got: {}",
        stderr
    );
}

#[test]
fn test_cli_doctor_nonexistent_workspace_fails_and_is_not_created() {
    let guard = TempDirGuard::new("flowrail_doctor_missing_test");
    let missing = guard.path().join("does-not-exist");

    let output = Command::new(env!("CARGO_BIN_EXE_flowrail"))
        .arg("--workspace")
        .arg(missing.to_str().unwrap())
        .arg("doctor")
        .output()
        .expect("flowrail doctor should run");

    assert!(
        !output.status.success(),
        "doctor on a nonexistent workspace must fail"
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("does not exist"),
        "expected an actionable missing-workspace error, got: {}",
        stderr
    );
    assert!(
        !missing.exists(),
        "doctor must not create the missing workspace directory"
    );
}

#[test]
fn test_cli_doctor_regular_file_workspace_fails() {
    let guard = TempDirGuard::new("flowrail_doctor_file_test");
    let file_path = guard.path().join("not-a-dir.txt");
    std::fs::write(&file_path, "plain file").unwrap();

    let output = Command::new(env!("CARGO_BIN_EXE_flowrail"))
        .arg("--workspace")
        .arg(file_path.to_str().unwrap())
        .arg("doctor")
        .output()
        .expect("flowrail doctor should run");

    assert!(
        !output.status.success(),
        "doctor on a regular-file workspace must fail"
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("not a directory"),
        "expected a not-a-directory error, got: {}",
        stderr
    );
}

#[test]
fn test_cli_doctor_empty_workspace_reports_empty_status() {
    let guard = TempDirGuard::new("flowrail_doctor_empty_test");
    let empty_dir = guard.path();

    let output = Command::new(env!("CARGO_BIN_EXE_flowrail"))
        .arg("--workspace")
        .arg(empty_dir.to_str().unwrap())
        .arg("doctor")
        .output()
        .expect("flowrail doctor should run");

    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("Flowrail System Doctor"));
    assert!(stdout.contains("Total Semantic Nodes: 0"));
    assert!(
        stdout.contains("no semantic nodes found"),
        "empty workspace must get an accurate empty status, got: {}",
        stdout
    );
    assert!(
        !stdout.contains("All systems operational"),
        "empty workspace must not be reported as fully healthy"
    );
}

#[test]
fn test_cli_mcp_stdio_ping() {
    use std::io::Write;
    use std::process::Stdio;

    let guard = TempDirGuard::new("flowrail_mcp_stdio_test");
    let temp_dir = guard.path();

    let mut child = Command::new(env!("CARGO_BIN_EXE_flowrail"))
        .arg("--workspace")
        .arg(temp_dir.to_str().unwrap())
        .arg("mcp")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .expect("flowrail mcp should spawn");

    {
        let stdin = child.stdin.as_mut().expect("child stdin should be piped");
        writeln!(
            stdin,
            r#"{{"jsonrpc":"2.0","id":1,"method":"initialize","params":{{"protocolVersion":"2024-11-05","capabilities":{{}},"clientInfo":{{"name":"test","version":"0"}}}}}}"#
        )
        .unwrap();
        writeln!(
            stdin,
            r#"{{"jsonrpc":"2.0","method":"notifications/initialized"}}"#
        )
        .unwrap();
        writeln!(stdin, r#"{{"jsonrpc":"2.0","id":2,"method":"ping"}}"#).unwrap();
        writeln!(stdin, r#"{{"jsonrpc":"2.0","id":"abc","method":"ping"}}"#).unwrap();
        writeln!(
            stdin,
            r#"{{"jsonrpc":"2.0","id":3,"method":"bogus/method"}}"#
        )
        .unwrap();
    } // dropping stdin delivers EOF so the server loop exits

    let output = child
        .wait_with_output()
        .expect("flowrail mcp should exit at EOF");
    assert!(output.status.success());

    let stdout = String::from_utf8_lossy(&output.stdout);
    let responses: Vec<serde_json::Value> = stdout
        .lines()
        .map(|line| serde_json::from_str(line).expect("each stdout line is one JSON-RPC response"))
        .collect();

    // The notification must not produce a response: 4 requests -> exactly 4 lines.
    assert_eq!(responses.len(), 4, "unexpected stdout: {}", stdout);
    assert_eq!(responses[0]["id"], 1);
    assert!(responses[0]["result"].is_object());

    // ping returns an empty result object with the id preserved (integer and string ids).
    assert_eq!(responses[1]["id"], 2);
    assert_eq!(responses[1]["result"], serde_json::json!({}));
    assert!(responses[1].get("error").is_none());
    assert_eq!(responses[2]["id"], "abc");
    assert_eq!(responses[2]["result"], serde_json::json!({}));
    assert!(responses[2].get("error").is_none());

    // Unknown methods still get Method not found.
    assert_eq!(responses[3]["id"], 3);
    assert_eq!(responses[3]["error"]["code"], -32601);
}

#[test]
fn test_cli_init_updates_gitignore_idempotently() {
    let guard = TempDirGuard::new("flowrail_gitignore_test");
    let temp_dir = guard.path();
    std::fs::write(temp_dir.join(".gitignore"), "node_modules/\n").unwrap();

    for _ in 0..2 {
        let output = Command::new(env!("CARGO_BIN_EXE_flowrail"))
            .arg("--workspace")
            .arg(temp_dir.to_str().unwrap())
            .arg("init")
            .arg("--target")
            .arg("claude")
            .output()
            .expect("flowrail init should run");
        assert!(output.status.success());
    }

    let gitignore = std::fs::read_to_string(temp_dir.join(".gitignore")).unwrap();
    assert_eq!(gitignore.matches(".flowrail/").count(), 1);
    assert_eq!(gitignore.matches(".corridor/").count(), 1);
}
