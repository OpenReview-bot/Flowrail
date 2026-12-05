use flowrail_ts_bridge::ast_slicer::TsAstSlicer;
use flowrail_ts_bridge::scip_loader::ScipGraphBuilder;
use std::fs;
use std::path::Path;

#[test]
fn test_analyze_file_detailed_reports_parse_errors() {
    let bad = "export function broken(: number { return 1; }\n";
    let analysis = TsAstSlicer::analyze_file_detailed(Path::new("bad.ts"), bad)
        .expect("detailed analysis must not hard-fail on a malformed parse");
    assert!(
        !analysis.parse_errors.is_empty(),
        "malformed source must surface parse diagnostics instead of looking complete"
    );
}

#[test]
fn test_analyze_file_detailed_keeps_recoverable_symbols() {
    // A lexer-level error (stray escape sequence as an identifier) is recoverable
    // for oxc: it records the diagnostic yet still yields surrounding declarations.
    let bad = "export function fine(): number { return 2; }\nconst \\u{1F600} = 1;\n";
    let analysis = TsAstSlicer::analyze_file_detailed(Path::new("bad.ts"), bad)
        .expect("detailed analysis must not hard-fail on a recoverable parse");
    assert!(
        !analysis.parse_errors.is_empty(),
        "recoverable parse errors must still be reported"
    );
    assert!(
        analysis.symbols.iter().any(|s| s.name == "fine"),
        "symbols the parser recovered must be preserved, not dropped"
    );
}

#[test]
fn test_analyze_file_detailed_clean_source_has_no_errors() {
    let good = "export function fine(): number { return 2; }\n";
    let analysis = TsAstSlicer::analyze_file_detailed(Path::new("good.ts"), good).unwrap();
    assert!(analysis.parse_errors.is_empty());
    assert_eq!(analysis.symbols.len(), 1);
}

#[test]
fn test_directory_index_reports_malformed_and_unreadable_files() {
    let dir = std::env::temp_dir().join(format!("flowrail_diag74_{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(dir.join("src")).unwrap();
    fs::write(
        dir.join("src/good.ts"),
        "export function good(): number { return 1; }\n",
    )
    .unwrap();
    fs::write(
        dir.join("src/broken.ts"),
        "export function broken(: number { return 1; }\n",
    )
    .unwrap();
    // Invalid UTF-8 bytes: fs::read_to_string fails on this file.
    fs::write(dir.join("src/unreadable.ts"), [0xff, 0xfe, 0x00, 0x61]).unwrap();

    let (graph, diagnostics) = ScipGraphBuilder::build_from_directory_with_diagnostics(&dir)
        .expect("directory indexing should still build a graph");

    assert!(
        graph.get_node_by_symbol("src/good.ts#good").is_some(),
        "valid files must index normally"
    );
    assert!(
        diagnostics.iter().any(|d| d.file_path == "src/broken.ts"),
        "malformed file must be reported with its identity, got: {diagnostics:?}"
    );
    assert!(
        diagnostics
            .iter()
            .any(|d| d.file_path == "src/unreadable.ts"),
        "unreadable file must be reported with its identity, got: {diagnostics:?}"
    );
    assert!(
        !diagnostics.iter().any(|d| d.file_path == "src/good.ts"),
        "valid file must not be reported, got: {diagnostics:?}"
    );

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn test_directory_index_valid_project_reports_no_diagnostics() {
    let dir = std::env::temp_dir().join(format!("flowrail_diag74_ok_{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(dir.join("src")).unwrap();
    fs::write(
        dir.join("src/good.ts"),
        "export function good(): number { return 1; }\n",
    )
    .unwrap();

    let (_graph, diagnostics) =
        ScipGraphBuilder::build_from_directory_with_diagnostics(&dir).unwrap();
    assert!(
        diagnostics.is_empty(),
        "valid project must index cleanly, got: {diagnostics:?}"
    );

    let _ = fs::remove_dir_all(&dir);
}
