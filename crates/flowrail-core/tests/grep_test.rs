use flowrail_core::grep::CorridorGrep;
use std::fs;

#[test]
fn test_grep_definitions_only() {
    let temp_dir = std::env::temp_dir().join("flowrail_grep_test");
    let _ = fs::remove_dir_all(&temp_dir);
    fs::create_dir_all(&temp_dir).unwrap();

    let sample_file = temp_dir.join("service.ts");
    let content = r#"
import { Logger } from "./logger";

export interface ServiceContract {
  run(): void;
}

// Helper comment
export function executeService() {
  const result = runCalculation();
  return result;
}

function helperInternal() {
  console.log("running");
}
"#;
    fs::write(&sample_file, content).unwrap();

    let report = CorridorGrep::search(
        &temp_dir,
        std::slice::from_ref(&sample_file),
        "Service",
        true, // definitions_only
        None,
        1,
        20,
        None,
    )
    .unwrap();

    assert_eq!(report.files.len(), 1);
    let matched_lines: Vec<_> = report.files[0]
        .lines
        .iter()
        .filter(|l| l.is_match)
        .collect();

    // Should match `export interface ServiceContract` and `export function executeService`
    assert_eq!(matched_lines.len(), 2);
    assert!(
        matched_lines[0]
            .content
            .contains("interface ServiceContract")
    );
    assert!(matched_lines[1].content.contains("function executeService"));

    let formatted = CorridorGrep::format_report_compact(&report);
    assert!(formatted.contains("[DEF]"));
    assert!(formatted.contains("service.ts"));

    let _ = fs::remove_dir_all(&temp_dir);
}

#[test]
fn test_grep_max_matches_caps_single_dense_file() {
    let temp_dir = std::env::temp_dir().join("flowrail_grep_test_max_single");
    let _ = fs::remove_dir_all(&temp_dir);
    fs::create_dir_all(&temp_dir).unwrap();

    let sample_file = temp_dir.join("service.ts");
    let content = "const a = \"needle\";\nconst b = \"needle\";\nconst c = \"needle\";\n";
    fs::write(&sample_file, content).unwrap();

    let report = CorridorGrep::search(
        &temp_dir,
        std::slice::from_ref(&sample_file),
        "needle",
        false,
        Some(true),
        0,
        1,
        None,
    )
    .unwrap();

    assert_eq!(report.total_matches, 1);
    assert_eq!(report.files.len(), 1);
    let matched: Vec<_> = report.files[0]
        .lines
        .iter()
        .filter(|l| l.is_match)
        .collect();
    assert_eq!(matched.len(), 1);
    assert_eq!(matched[0].line_number, 1);

    let _ = fs::remove_dir_all(&temp_dir);
}

#[test]
fn test_grep_max_matches_is_global_across_files() {
    let temp_dir = std::env::temp_dir().join("flowrail_grep_test_max_multi");
    let _ = fs::remove_dir_all(&temp_dir);
    fs::create_dir_all(&temp_dir).unwrap();

    let file_a = temp_dir.join("a.ts");
    fs::write(&file_a, "needle one\nneedle two\n").unwrap();
    let file_b = temp_dir.join("b.ts");
    fs::write(&file_b, "needle three\nneedle four\n").unwrap();

    let report = CorridorGrep::search(
        &temp_dir,
        &[file_a, file_b],
        "needle",
        false,
        Some(true),
        0,
        3,
        None,
    )
    .unwrap();

    assert_eq!(report.total_matches, 3);
    assert_eq!(report.files.len(), 2);
    let count_matches = |idx: usize| {
        report.files[idx]
            .lines
            .iter()
            .filter(|l| l.is_match)
            .count()
    };
    assert_eq!(count_matches(0), 2);
    assert_eq!(count_matches(1), 1);

    let _ = fs::remove_dir_all(&temp_dir);
}

#[test]
fn test_grep_max_matches_with_definitions_only() {
    let temp_dir = std::env::temp_dir().join("flowrail_grep_test_max_defs");
    let _ = fs::remove_dir_all(&temp_dir);
    fs::create_dir_all(&temp_dir).unwrap();

    let sample_file = temp_dir.join("defs.ts");
    let content = "const needlePlain = 1;\nexport function needleFirst() {}\nexport function needleSecond() {}\n";
    fs::write(&sample_file, content).unwrap();

    let report = CorridorGrep::search(
        &temp_dir,
        std::slice::from_ref(&sample_file),
        "needle",
        true, // definitions_only
        Some(true),
        0,
        1,
        None,
    )
    .unwrap();

    // The non-definition hit must not consume the budget, and the second
    // definition must be cut off by the limit.
    assert_eq!(report.total_matches, 1);
    let matched: Vec<_> = report.files[0]
        .lines
        .iter()
        .filter(|l| l.is_match)
        .collect();
    assert_eq!(matched.len(), 1);
    assert!(matched[0].content.contains("needleFirst"));

    let _ = fs::remove_dir_all(&temp_dir);
}

#[test]
fn test_grep_max_matches_context_stays_with_retained_match() {
    let temp_dir = std::env::temp_dir().join("flowrail_grep_test_max_context");
    let _ = fs::remove_dir_all(&temp_dir);
    fs::create_dir_all(&temp_dir).unwrap();

    let sample_file = temp_dir.join("ctx.ts");
    let content = "line zero\nneedle here\nline two\nline three needle\nline four\n";
    fs::write(&sample_file, content).unwrap();

    let report = CorridorGrep::search(
        &temp_dir,
        std::slice::from_ref(&sample_file),
        "needle",
        false,
        Some(true),
        1, // context_lines
        1, // max_matches
        None,
    )
    .unwrap();

    assert_eq!(report.total_matches, 1);
    let lines = &report.files[0].lines;
    // Only the retained match (line 2) and its context window (lines 1-3) appear;
    // the excluded match on line 4 contributes nothing.
    let numbers: Vec<usize> = lines.iter().map(|l| l.line_number).collect();
    assert_eq!(numbers, vec![1, 2, 3]);
    let matched: Vec<_> = lines.iter().filter(|l| l.is_match).collect();
    assert_eq!(matched.len(), 1);
    assert_eq!(matched[0].line_number, 2);

    let _ = fs::remove_dir_all(&temp_dir);
}
