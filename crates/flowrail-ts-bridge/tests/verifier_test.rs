use flowrail_ts_bridge::verifier::TsGateVerifier;
use std::fs;
use std::path::{Path, PathBuf};

/// Locates a real TypeScript install for the full-typecheck fixture: the
/// ecommerce fixture's pinned devDependency, an explicit override, or a
/// global npm install. Returns None when no real tsc is available.
fn locate_typescript() -> Option<PathBuf> {
    if let Ok(dir) = std::env::var("FLOWRAIL_TEST_TYPESCRIPT_DIR") {
        let p = PathBuf::from(dir);
        if p.join("bin/tsc").exists() {
            return Some(p);
        }
    }
    let fixture = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../docs/Flowrail-Full-Specs/fixtures/ecommerce-trap/node_modules/typescript");
    if fixture.join("bin/tsc").exists() {
        return Some(fixture);
    }
    if let Ok(out) = std::process::Command::new("npm")
        .args(["root", "-g"])
        .output()
    {
        let root = String::from_utf8_lossy(&out.stdout).trim().to_string();
        let p = PathBuf::from(root).join("typescript");
        if p.join("bin/tsc").exists() {
            return Some(p);
        }
    }
    None
}

/// Links the located TypeScript install into the fixture workspace so the
/// verifier's `npx tsc` resolves it locally without any network access.
fn link_typescript(workspace: &Path, ts_dir: &Path) {
    let bin_dir = workspace.join("node_modules/.bin");
    fs::create_dir_all(&bin_dir).unwrap();
    std::os::unix::fs::symlink(ts_dir, workspace.join("node_modules/typescript")).unwrap();
    std::os::unix::fs::symlink("../typescript/bin/tsc", bin_dir.join("tsc")).unwrap();
}

const VALID_TS: &str = "export interface Valid { a: number; }";

#[test]
fn test_verifier_syntax_validation() {
    let workspace = Path::new(".");
    let valid_ts = "export interface Valid { a: number; }";
    let invalid_ts = "export interface Invalid { a: number "; // missing closing brace

    let clean = TsGateVerifier::verify_gate_edit(workspace, "valid.ts", valid_ts, false).unwrap();
    assert!(
        clean.diagnostics.is_empty(),
        "Valid TypeScript should produce 0 diagnostics"
    );
    assert!(clean.syntax_clean);
    assert!(!clean.typecheck_ran, "typecheck was not requested");

    let errors =
        TsGateVerifier::verify_gate_edit(workspace, "invalid.ts", invalid_ts, false).unwrap();
    assert!(
        !errors.diagnostics.is_empty(),
        "Broken syntax must produce syntax error diagnostics"
    );
    assert!(errors.diagnostics[0].contains("[Syntax Error]"));
    assert!(!errors.syntax_clean);
}

fn fake_compiler_workspace(name: &str) -> PathBuf {
    let dir =
        std::env::temp_dir().join(format!("flowrail_verifier_{}_{}", name, std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

static FAKE_EXEC_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn write_fake_compiler(dir: &Path, body: &str) -> PathBuf {
    let path = dir.join("fake-npx");
    fs::write(&path, format!("#!/bin/sh\n{}\n", body)).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
    }
    path
}

#[test]
fn test_verifier_missing_compiler_fails_closed() {
    let _guard = FAKE_EXEC_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let dir = fake_compiler_workspace("missing");
    let missing = dir.join("no-such-npx");
    let result =
        TsGateVerifier::verify_gate_edit_with_compiler(&dir, "valid.ts", VALID_TS, true, &missing)
            .unwrap();
    assert!(result.syntax_clean);
    assert!(!result.typecheck_ran, "compiler never ran");
    assert!(
        result
            .diagnostics
            .iter()
            .any(|d| d.contains("[Type Check Unavailable]")),
        "spawn failure must be reported, got: {:?}",
        result.diagnostics
    );
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn test_verifier_global_compiler_error_fails_closed() {
    let _guard = FAKE_EXEC_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let dir = fake_compiler_workspace("global");
    let compiler = write_fake_compiler(
        &dir,
        "echo \"error TS5058: The specified path does not exist: 'tsconfig.json'.\"\nexit 1",
    );
    let result =
        TsGateVerifier::verify_gate_edit_with_compiler(&dir, "valid.ts", VALID_TS, true, &compiler)
            .unwrap();
    assert!(
        result.typecheck_ran,
        "compiler executed and completed, diagnostics: {:?}",
        result.diagnostics
    );
    assert!(
        result.diagnostics.iter().any(|d| d.contains("TS5058")),
        "global error naming no target file must be preserved, got: {:?}",
        result.diagnostics
    );
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn test_verifier_target_file_error_reported() {
    let _guard = FAKE_EXEC_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let dir = fake_compiler_workspace("target");
    let compiler = write_fake_compiler(
        &dir,
        "echo \"src/valid.ts(1,20): error TS2322: Type 'string' is not assignable to type 'number'.\"\nexit 2",
    );
    let result = TsGateVerifier::verify_gate_edit_with_compiler(
        &dir,
        "src/valid.ts",
        VALID_TS,
        true,
        &compiler,
    )
    .unwrap();
    assert!(
        result.typecheck_ran,
        "diagnostics: {:?}",
        result.diagnostics
    );
    assert!(
        result
            .diagnostics
            .iter()
            .any(|d| d.contains("[Type Error]") && d.contains("TS2322")),
        "target-file error must be reported, got: {:?}",
        result.diagnostics
    );
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn test_verifier_unclassified_nonzero_exit_fails_closed() {
    let _guard = FAKE_EXEC_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let dir = fake_compiler_workspace("unclassified");
    let compiler =
        write_fake_compiler(&dir, "echo \"totally unstructured failure output\"\nexit 1");
    let result =
        TsGateVerifier::verify_gate_edit_with_compiler(&dir, "valid.ts", VALID_TS, true, &compiler)
            .unwrap();
    assert!(
        result.typecheck_ran,
        "diagnostics: {:?}",
        result.diagnostics
    );
    assert!(
        result
            .diagnostics
            .iter()
            .any(|d| d.contains("[Type Check Failed]")),
        "nonzero exit with malformed output must fail closed, got: {:?}",
        result.diagnostics
    );
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn test_verifier_compiler_success_reports_ran() {
    let _guard = FAKE_EXEC_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let dir = fake_compiler_workspace("success");
    let compiler = write_fake_compiler(&dir, "exit 0");
    let result =
        TsGateVerifier::verify_gate_edit_with_compiler(&dir, "valid.ts", VALID_TS, true, &compiler)
            .unwrap();
    assert!(result.syntax_clean);
    assert!(
        result.typecheck_ran,
        "diagnostics: {:?}",
        result.diagnostics
    );
    assert!(
        result.diagnostics.is_empty(),
        "clean compiler run must stay clean, got: {:?}",
        result.diagnostics
    );
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn test_verifier_syntax_failure_skips_typecheck() {
    let dir = fake_compiler_workspace("syntax_first");
    let missing = dir.join("no-such-npx");
    let result = TsGateVerifier::verify_gate_edit_with_compiler(
        &dir,
        "invalid.ts",
        "export interface Invalid { a: number ",
        true,
        &missing,
    )
    .unwrap();
    assert!(!result.syntax_clean);
    assert!(!result.typecheck_ran);
    assert!(
        result
            .diagnostics
            .iter()
            .all(|d| d.contains("[Syntax Error]")),
        "typecheck must not be attempted after a syntax failure, got: {:?}",
        result.diagnostics
    );
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn test_verifier_full_typecheck_compiles_proposed_bytes_and_restores_disk() {
    let Some(ts_dir) = locate_typescript() else {
        eprintln!(
            "SKIP: no real TypeScript install found (ecommerce fixture deps, \
             FLOWRAIL_TEST_TYPESCRIPT_DIR, or a global npm install)"
        );
        return;
    };

    let workspace = std::env::temp_dir().join(format!(
        "flowrail_verifier_tsc_{}_{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos()
    ));
    let _ = fs::remove_dir_all(&workspace);
    fs::create_dir_all(workspace.join("src")).unwrap();
    link_typescript(&workspace, &ts_dir);
    fs::write(
        workspace.join("tsconfig.json"),
        r#"{"compilerOptions":{"strict":true,"target":"ES2022","lib":["ES2022"],"types":[]},"include":["src"]}"#,
    )
    .unwrap();
    let original = "export const count: number = 1;\n";
    let counter_path = workspace.join("src/counter.ts");
    fs::write(&counter_path, original).unwrap();

    // A syntax-valid edit with a semantic error must be caught by the full
    // typecheck even though the file on disk is still the valid original.
    let bad = TsGateVerifier::verify_gate_edit(
        &workspace,
        "src/counter.ts",
        "export const count: number = 'wrong';\n",
        true,
    )
    .unwrap();
    assert!(
        bad.diagnostics.iter().any(|d| d.contains("TS2322")),
        "Full typecheck must compile the proposed bytes and report TS2322, got: {:?}",
        bad.diagnostics
    );
    assert_eq!(
        fs::read_to_string(&counter_path).unwrap(),
        original,
        "Verification must restore the pre-edit working tree"
    );

    // A corrected edit is evaluated against its own bytes and comes back clean.
    let good = TsGateVerifier::verify_gate_edit(
        &workspace,
        "src/counter.ts",
        "export const count: number = 2;\n",
        true,
    )
    .unwrap();
    assert!(
        good.diagnostics.is_empty(),
        "Corrected candidate must typecheck clean, got: {:?}",
        good.diagnostics
    );
    assert_eq!(
        fs::read_to_string(&counter_path).unwrap(),
        original,
        "Verification must restore the pre-edit working tree"
    );

    let _ = fs::remove_dir_all(&workspace);
}
