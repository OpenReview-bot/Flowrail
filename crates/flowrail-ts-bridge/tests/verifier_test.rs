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
    let fixture = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(
        "../../docs/Flowrail-Full-Specs/fixtures/ecommerce-trap/node_modules/typescript",
    );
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

#[test]
fn test_verifier_syntax_validation() {
    let workspace = Path::new(".");
    let valid_ts = "export interface Valid { a: number; }";
    let invalid_ts = "export interface Invalid { a: number "; // missing closing brace

    let clean = TsGateVerifier::verify_gate_edit(workspace, "valid.ts", valid_ts, false).unwrap();
    assert!(
        clean.is_empty(),
        "Valid TypeScript should produce 0 diagnostics"
    );

    let errors =
        TsGateVerifier::verify_gate_edit(workspace, "invalid.ts", invalid_ts, false).unwrap();
    assert!(
        !errors.is_empty(),
        "Broken syntax must produce syntax error diagnostics"
    );
    assert!(errors[0].contains("[Syntax Error]"));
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
        bad.iter().any(|d| d.contains("TS2322")),
        "Full typecheck must compile the proposed bytes and report TS2322, got: {:?}",
        bad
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
        good.is_empty(),
        "Corrected candidate must typecheck clean, got: {:?}",
        good
    );
    assert_eq!(
        fs::read_to_string(&counter_path).unwrap(),
        original,
        "Verification must restore the pre-edit working tree"
    );

    let _ = fs::remove_dir_all(&workspace);
}
