use flowrail_core::graph::{CodebaseGraph, NodeRole};
use flowrail_ts_bridge::scip_loader::ScipGraphBuilder;
use std::fs;

#[test]
fn test_build_from_directory_ast_fallback() {
    let temp_dir = std::env::temp_dir().join(format!("flowrail_scip_test_{}", std::process::id()));
    let _ = fs::remove_dir_all(&temp_dir);
    fs::create_dir_all(temp_dir.join("src/tax")).unwrap();
    fs::create_dir_all(temp_dir.join("src/checkout")).unwrap();

    let types_code = r#"
export interface TaxCalculationResult {
    vat: number;
    total: number;
}
"#;
    fs::write(temp_dir.join("src/tax/tax.types.ts"), types_code).unwrap();

    let controller_code = r#"
import { TaxCalculationResult } from "../tax/tax.types";

export class CheckoutController {
    processCheckout(): TaxCalculationResult {
        return { vat: 10, total: 110 };
    }
}
"#;
    fs::write(
        temp_dir.join("src/checkout/checkout.controller.ts"),
        controller_code,
    )
    .unwrap();

    let graph = ScipGraphBuilder::build_from_directory(&temp_dir)
        .expect("Should build graph from directory");
    assert!(graph.node_count() >= 2);

    let types_node = graph.get_node_by_symbol("src/tax/tax.types.ts#TaxCalculationResult");
    assert!(
        types_node.is_some(),
        "TaxCalculationResult symbol must exist"
    );
    assert_eq!(types_node.unwrap().role, NodeRole::ContractDefinition);

    let ctrl_node =
        graph.get_node_by_symbol("src/checkout/checkout.controller.ts#CheckoutController");
    assert!(ctrl_node.is_some(), "CheckoutController symbol must exist");
    assert_eq!(ctrl_node.unwrap().role, NodeRole::EntryGate);

    let _ = fs::remove_dir_all(&temp_dir);
}

#[test]
fn test_update_file_in_graph_removes_deleted_symbols() {
    let temp_dir =
        std::env::temp_dir().join(format!("flowrail_update_test_{}", std::process::id()));
    let _ = fs::remove_dir_all(&temp_dir);
    fs::create_dir_all(temp_dir.join("src")).unwrap();

    let file_path = temp_dir.join("src/service.ts");
    let code_v1 = r#"
export function calculateA(): number { return 1; }
export function calculateB(): number { return 2; }
"#;
    fs::write(&file_path, code_v1).unwrap();

    let mut graph = ScipGraphBuilder::build_from_directory(&temp_dir).unwrap();
    assert!(
        graph
            .get_node_by_symbol("src/service.ts#calculateA")
            .is_some()
    );
    assert!(
        graph
            .get_node_by_symbol("src/service.ts#calculateB")
            .is_some()
    );

    // Version 2: calculateB is deleted, calculateC is added
    let code_v2 = r#"
export function calculateA(): number { return 10; }
export function calculateC(): number { return 30; }
"#;
    fs::write(&file_path, code_v2).unwrap();

    ScipGraphBuilder::update_file_in_graph(&mut graph, &temp_dir, &file_path).unwrap();

    // calculateA must still exist
    assert!(
        graph
            .get_node_by_symbol("src/service.ts#calculateA")
            .is_some()
    );
    // calculateC must now exist
    assert!(
        graph
            .get_node_by_symbol("src/service.ts#calculateC")
            .is_some()
    );
    // calculateB must have been pruned!
    assert!(
        graph
            .get_node_by_symbol("src/service.ts#calculateB")
            .is_none(),
        "Deleted symbol must be pruned from graph on incremental file update"
    );

    let _ = fs::remove_dir_all(&temp_dir);
}

// ---- Issue #57: SCIP occurrences must resolve by full (line, column) ranges ----

use protobuf::{EnumOrUnknown, Message, MessageField};
use scip::types::{Document, Index as ScipIndex, Metadata, Occurrence, SymbolRole, TextEncoding};

/// Converts a byte position in `source` to a SCIP (line, character) pair using
/// the given column encoding (UTF-8 byte offsets or UTF-16 code units).
fn scip_position(source: &str, byte_pos: usize, utf16: bool) -> (i32, i32) {
    let before = &source[..byte_pos];
    let line = before.matches('\n').count() as i32;
    let line_start = before.rfind('\n').map(|i| i + 1).unwrap_or(0);
    let prefix = &source[line_start..byte_pos];
    let col = if utf16 {
        prefix.chars().map(|c| c.len_utf16()).sum::<usize>()
    } else {
        prefix.len()
    };
    (line, col as i32)
}

fn scip_occurrence(
    source: &str,
    byte_pos: usize,
    byte_len: usize,
    symbol: &str,
    symbol_roles: i32,
    utf16: bool,
) -> Occurrence {
    let (line, col) = scip_position(source, byte_pos, utf16);
    let text = &source[byte_pos..byte_pos + byte_len];
    let end_col = col
        + if utf16 {
            text.chars().map(|c| c.len_utf16()).sum::<usize>()
        } else {
            text.len()
        } as i32;
    Occurrence {
        range: vec![line, col, end_col],
        symbol: symbol.to_string(),
        symbol_roles,
        ..Default::default()
    }
}

fn build_scip_graph(
    dir_name: &str,
    rel_path: &str,
    source: &str,
    occurrences: Vec<Occurrence>,
    utf16: bool,
) -> CodebaseGraph {
    let temp_dir = std::env::temp_dir().join(format!("{}_{}", dir_name, std::process::id()));
    let _ = fs::remove_dir_all(&temp_dir);
    let file_path = temp_dir.join(rel_path);
    fs::create_dir_all(file_path.parent().unwrap()).unwrap();
    fs::write(&file_path, source).unwrap();

    let mut metadata = Metadata::new();
    metadata.text_document_encoding = EnumOrUnknown::new(if utf16 {
        TextEncoding::UTF16
    } else {
        TextEncoding::UTF8
    });
    let mut doc = Document::new();
    doc.relative_path = rel_path.to_string();
    doc.occurrences = occurrences;
    let mut index = ScipIndex::new();
    index.metadata = MessageField::some(metadata);
    index.documents = vec![doc];
    let scip_path = temp_dir.join("index.scip");
    fs::write(&scip_path, index.write_to_bytes().unwrap()).unwrap();

    let graph = ScipGraphBuilder::build_from_scip_file(&temp_dir, &scip_path)
        .expect("SCIP graph should build");
    let _ = fs::remove_dir_all(&temp_dir);
    graph
}

fn graph_has_edge(graph: &CodebaseGraph, from: &str, to: &str) -> bool {
    let (Some(from_idx), Some(to_idx)) = (graph.get_node_index(from), graph.get_node_index(to))
    else {
        return false;
    };
    graph
        .graph
        .edge_indices()
        .any(|e| graph.graph.edge_endpoints(e) == Some((from_idx, to_idx)))
}

fn name_pos(source: &str, decl_prefix: &str) -> usize {
    source.find(decl_prefix).unwrap() + decl_prefix.len()
}

#[test]
fn test_scip_same_line_definitions_keep_distinct_spans_and_edges() {
    let source = "export function first(): number { return 1; } export function second(): number { return helper(); } export function helper(): number { return 42; }\n";
    let sym_first = "scip-typescript npm flowrail-test 1.0.0 src/`same-line.ts`/first().";
    let sym_second = "scip-typescript npm flowrail-test 1.0.0 src/`same-line.ts`/second().";
    let sym_helper = "scip-typescript npm flowrail-test 1.0.0 src/`same-line.ts`/helper().";
    let def = SymbolRole::Definition as i32;

    let first_pos = name_pos(source, "export function ");
    let second_pos = source.find("function second").unwrap() + "function ".len();
    let helper_pos = source.find("function helper").unwrap() + "function ".len();
    let call_pos = source.find("return helper()").unwrap() + "return ".len();

    let occurrences = vec![
        scip_occurrence(source, first_pos, 5, sym_first, def, false),
        scip_occurrence(source, second_pos, 6, sym_second, def, false),
        scip_occurrence(source, helper_pos, 6, sym_helper, def, false),
        scip_occurrence(source, call_pos, 6, sym_helper, 0, false),
    ];
    let graph = build_scip_graph(
        "flowrail_scip_sameline",
        "src/same-line.ts",
        source,
        occurrences,
        false,
    );

    let first = graph.get_node_by_symbol(sym_first).expect("first node");
    let second = graph.get_node_by_symbol(sym_second).expect("second node");
    let helper = graph.get_node_by_symbol(sym_helper).expect("helper node");

    // Each declaration on the shared line keeps its own span.
    assert_eq!(
        first.byte_range.0,
        source.find("export function first").unwrap()
    );
    assert_eq!(
        second.byte_range.0,
        source.find("export function second").unwrap()
    );
    assert_eq!(
        helper.byte_range.0,
        source.find("export function helper").unwrap()
    );
    assert!(second.byte_range.0 <= call_pos && call_pos < second.byte_range.1);
    assert!(!(first.byte_range.0 <= call_pos && call_pos < first.byte_range.1));
    assert_ne!(first.signature_hash, second.signature_hash);
    assert_ne!(second.signature_hash, helper.signature_hash);

    // The call edge belongs to the second function only.
    assert!(graph_has_edge(&graph, sym_second, sym_helper));
    assert!(!graph_has_edge(&graph, sym_first, sym_helper));
    assert_eq!(graph.edge_count(), 1);
}

#[test]
fn test_scip_same_line_definitions_utf16_columns() {
    // Non-ASCII text before the declarations: UTF-16 columns differ from byte
    // offsets, so byte-based matching would land inside the wrong span.
    let source = "export const label = \"héllo → wörld\"; export function first(): number { return 1; } export function second(): number { return helper(); } export function helper(): number { return 42; }\n";
    let sym_first = "scip-typescript npm flowrail-test 1.0.0 src/`utf16.ts`/first().";
    let sym_second = "scip-typescript npm flowrail-test 1.0.0 src/`utf16.ts`/second().";
    let sym_helper = "scip-typescript npm flowrail-test 1.0.0 src/`utf16.ts`/helper().";
    let def = SymbolRole::Definition as i32;

    let first_pos = source.find("function first").unwrap() + "function ".len();
    let second_pos = source.find("function second").unwrap() + "function ".len();
    let helper_pos = source.find("function helper").unwrap() + "function ".len();
    let call_pos = source.find("return helper()").unwrap() + "return ".len();

    let occurrences = vec![
        scip_occurrence(source, first_pos, 5, sym_first, def, true),
        scip_occurrence(source, second_pos, 6, sym_second, def, true),
        scip_occurrence(source, helper_pos, 6, sym_helper, def, true),
        scip_occurrence(source, call_pos, 6, sym_helper, 0, true),
    ];
    let graph = build_scip_graph(
        "flowrail_scip_utf16",
        "src/utf16.ts",
        source,
        occurrences,
        true,
    );

    let first = graph.get_node_by_symbol(sym_first).expect("first node");
    let second = graph.get_node_by_symbol(sym_second).expect("second node");
    assert_eq!(
        second.byte_range.0,
        source.find("export function second").unwrap()
    );
    assert!(second.byte_range.0 <= call_pos && call_pos < second.byte_range.1);
    assert!(!(first.byte_range.0 <= call_pos && call_pos < first.byte_range.1));
    assert_ne!(first.signature_hash, second.signature_hash);

    assert!(graph_has_edge(&graph, sym_second, sym_helper));
    assert!(!graph_has_edge(&graph, sym_first, sym_helper));
    assert_eq!(graph.edge_count(), 1);
}

#[test]
fn test_scip_same_line_method_reference_belongs_to_method_not_class() {
    let source = "export class Worker { alpha(): number { return helper(); } beta(): number { return 2; } } export function helper(): number { return 42; }\n";
    let sym_worker = "scip-typescript npm flowrail-test 1.0.0 src/`worker.ts`/Worker#";
    let sym_alpha = "scip-typescript npm flowrail-test 1.0.0 src/`worker.ts`/Worker#alpha().";
    let sym_beta = "scip-typescript npm flowrail-test 1.0.0 src/`worker.ts`/Worker#beta().";
    let sym_helper = "scip-typescript npm flowrail-test 1.0.0 src/`worker.ts`/helper().";
    let def = SymbolRole::Definition as i32;

    let worker_pos = source.find("class Worker").unwrap() + "class ".len();
    let alpha_pos = source.find("alpha()").unwrap();
    let beta_pos = source.find("beta()").unwrap();
    let helper_pos = source.find("function helper").unwrap() + "function ".len();
    let call_pos = source.find("return helper()").unwrap() + "return ".len();

    let occurrences = vec![
        scip_occurrence(source, worker_pos, 6, sym_worker, def, false),
        scip_occurrence(source, alpha_pos, 5, sym_alpha, def, false),
        scip_occurrence(source, beta_pos, 4, sym_beta, def, false),
        scip_occurrence(source, helper_pos, 6, sym_helper, def, false),
        scip_occurrence(source, call_pos, 6, sym_helper, 0, false),
    ];
    let graph = build_scip_graph(
        "flowrail_scip_methods",
        "src/worker.ts",
        source,
        occurrences,
        false,
    );

    let worker = graph.get_node_by_symbol(sym_worker).expect("Worker node");
    let alpha = graph.get_node_by_symbol(sym_alpha).expect("alpha node");
    assert_ne!(alpha.byte_range, worker.byte_range);
    assert!(alpha.byte_range.0 <= alpha_pos && alpha_pos < alpha.byte_range.1);
    assert!(!(alpha.byte_range.0 <= beta_pos && beta_pos < alpha.byte_range.1));
    assert!(worker.byte_range.0 <= beta_pos && beta_pos < worker.byte_range.1);

    // The reference inside alpha's body is owned by the method, not the class.
    assert!(graph_has_edge(&graph, sym_alpha, sym_helper));
    assert!(!graph_has_edge(&graph, sym_worker, sym_helper));
    assert!(!graph_has_edge(&graph, sym_beta, sym_helper));
    assert_eq!(graph.edge_count(), 1);
}

#[test]
fn test_scip_parameter_symbol_filter() {
    assert!(ScipGraphBuilder::is_parameter_symbol(
        "scip-typescript npm pkg 1.0.0 src/`send-ledger.ts`/SendLedger#accepted().(id)"
    ));
    assert!(!ScipGraphBuilder::is_parameter_symbol(
        "scip-typescript npm pkg 1.0.0 src/`send-ledger.ts`/SendLedger#accepted()."
    ));
    assert!(!ScipGraphBuilder::is_parameter_symbol(
        "src/send-ledger.ts#SendLedger.accepted"
    ));
}
