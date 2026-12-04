use flowrail_ts_bridge::verifier::TsGateVerifier;
use std::fs;
use std::path::{Path, PathBuf};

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
