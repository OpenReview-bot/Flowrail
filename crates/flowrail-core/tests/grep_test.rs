use flowrail_core::grep::{CorridorGrep, GrepMode};
use std::fs;
use std::path::PathBuf;

fn write_sample(dir_name: &str, content: &str) -> (PathBuf, PathBuf) {
    let temp_dir = std::env::temp_dir().join(dir_name);
    let _ = fs::remove_dir_all(&temp_dir);
    fs::create_dir_all(&temp_dir).unwrap();
    let sample_file = temp_dir.join("sample.ts");
    fs::write(&sample_file, content).unwrap();
    (temp_dir, sample_file)
}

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
        GrepMode::Literal,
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
fn test_grep_regex_alternation_finds_both_lines() {
    let (temp_dir, sample_file) = write_sample("flowrail_grep_regex_alt", "foo\nbar\nbaz\n");

    let report = CorridorGrep::search(
        &temp_dir,
        std::slice::from_ref(&sample_file),
        "foo|bar",
        GrepMode::Regex,
        false,
        None,
        0,
        20,
        None,
    )
    .unwrap();

    assert_eq!(report.total_matches, 2);
    let matched: Vec<&str> = report.files[0]
        .lines
        .iter()
        .filter(|l| l.is_match)
        .map(|l| l.content.as_str())
        .collect();
    assert_eq!(matched, vec!["foo", "bar"]);

    let _ = fs::remove_dir_all(&temp_dir);
}

#[test]
fn test_grep_literal_mode_matches_exact_pipe_text() {
    let (temp_dir, sample_file) =
        write_sample("flowrail_grep_literal_pipe", "foo\nbar\nfoo|bar\n");

    let report = CorridorGrep::search(
        &temp_dir,
        std::slice::from_ref(&sample_file),
        "foo|bar",
        GrepMode::Literal,
        false,
        None,
        0,
        20,
        None,
    )
    .unwrap();

    assert_eq!(report.total_matches, 1);
    let matched: Vec<&str> = report.files[0]
        .lines
        .iter()
        .filter(|l| l.is_match)
        .map(|l| l.content.as_str())
        .collect();
    assert_eq!(matched, vec!["foo|bar"]);

    let _ = fs::remove_dir_all(&temp_dir);
}

#[test]
fn test_grep_invalid_regex_returns_actionable_error() {
    let (temp_dir, sample_file) = write_sample("flowrail_grep_bad_regex", "foo\n");

    let result = CorridorGrep::search(
        &temp_dir,
        std::slice::from_ref(&sample_file),
        "foo(",
        GrepMode::Regex,
        false,
        None,
        0,
        20,
        None,
    );

    let err = result.expect_err("malformed regex must error, not silently match literally");
    let message = format!("{err}");
    assert!(message.contains("Invalid regex"), "got: {message}");
    assert!(message.contains("foo("), "got: {message}");

    let _ = fs::remove_dir_all(&temp_dir);
}

#[test]
fn test_grep_regex_smart_case_and_explicit_case_flag() {
    let (temp_dir, sample_file) = write_sample("flowrail_grep_regex_case", "FOO\nfoo\n");

    // Smart case: all-lowercase query searches case-insensitively.
    let report = CorridorGrep::search(
        &temp_dir,
        std::slice::from_ref(&sample_file),
        "foo",
        GrepMode::Regex,
        false,
        None,
        0,
        20,
        None,
    )
    .unwrap();
    assert_eq!(report.total_matches, 2);

    // Explicit case-sensitive flag is honored in regex mode.
    let report = CorridorGrep::search(
        &temp_dir,
        std::slice::from_ref(&sample_file),
        "foo",
        GrepMode::Regex,
        false,
        Some(true),
        0,
        20,
        None,
    )
    .unwrap();
    assert_eq!(report.total_matches, 1);

    let _ = fs::remove_dir_all(&temp_dir);
}
