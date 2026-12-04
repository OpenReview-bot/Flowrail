use flowrail_core::graph::{CodebaseGraph, EdgeConfidence, EdgeKind, NodeRole};
use flowrail_ts_bridge::scip_loader::ScipGraphBuilder;
use std::fs;
use std::path::PathBuf;

fn edges_between(
    graph: &CodebaseGraph,
    from: &str,
    to: &str,
) -> Vec<(EdgeKind, EdgeConfidence, usize)> {
    let from_idx = graph
        .get_node_index(from)
        .unwrap_or_else(|| panic!("missing node {from}"));
    let to_idx = graph
        .get_node_index(to)
        .unwrap_or_else(|| panic!("missing node {to}"));
    graph
        .graph
        .raw_edges()
        .iter()
        .filter(|e| e.source() == from_idx && e.target() == to_idx)
        .map(|e| (e.weight.kind, e.weight.confidence, e.weight.call_site_line))
        .collect()
}

fn write_fixture(tag: &str, files: &[(&str, &str)]) -> PathBuf {
    let temp_dir =
        std::env::temp_dir().join(format!("flowrail_ref_test_{}_{}", std::process::id(), tag));
    let _ = fs::remove_dir_all(&temp_dir);
    for (rel, code) in files {
        let path = temp_dir.join(rel);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, code).unwrap();
    }
    temp_dir
}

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

#[test]
fn test_ast_fallback_no_edge_for_unused_import() {
    let temp_dir = write_fixture(
        "unused",
        &[
            ("src/a.ts", "export function foo(): number { return 42; }\n"),
            (
                "src/b.ts",
                "import { foo } from \"./a\";\n\nexport function bar(): number { return 0; }\n",
            ),
        ],
    );

    let graph = ScipGraphBuilder::build_from_directory(&temp_dir).unwrap();
    assert!(
        edges_between(&graph, "src/b.ts#bar", "src/a.ts#foo").is_empty(),
        "an import that is never referenced must not create an edge"
    );

    let _ = fs::remove_dir_all(&temp_dir);
}

#[test]
fn test_ast_fallback_no_edge_for_string_or_comment_mention() {
    let temp_dir = write_fixture(
        "textual",
        &[
            ("src/a.ts", "export function foo(): number { return 42; }\n"),
            (
                "src/b.ts",
                "import { foo } from \"./a\";\n\nexport function bar(): string {\n    // foo does the real work elsewhere\n    return \"foo\";\n}\n",
            ),
        ],
    );

    let graph = ScipGraphBuilder::build_from_directory(&temp_dir).unwrap();
    assert!(
        edges_between(&graph, "src/b.ts#bar", "src/a.ts#foo").is_empty(),
        "mentions inside comments and string literals must not create an edge"
    );

    let _ = fs::remove_dir_all(&temp_dir);
}

#[test]
fn test_ast_fallback_no_edge_for_shadowed_import_name() {
    let temp_dir = write_fixture(
        "shadowed",
        &[
            ("src/a.ts", "export function foo(): number { return 42; }\n"),
            (
                "src/b.ts",
                "import { foo } from \"./a\";\n\nexport function bar(): number {\n    const foo = 7;\n    return foo;\n}\n",
            ),
        ],
    );

    let graph = ScipGraphBuilder::build_from_directory(&temp_dir).unwrap();
    assert!(
        edges_between(&graph, "src/b.ts#bar", "src/a.ts#foo").is_empty(),
        "references to a shadowing local binding must not create an edge to the import"
    );

    let _ = fs::remove_dir_all(&temp_dir);
}

#[test]
fn test_ast_fallback_genuine_call_edge_uses_call_site() {
    let temp_dir = write_fixture(
        "realcall",
        &[
            ("src/a.ts", "export function foo(): number { return 42; }\n"),
            (
                "src/b.ts",
                "import { foo } from \"./a\";\n\nexport function bar(): number {\n    const x = 1;\n    return foo() + x;\n}\n",
            ),
        ],
    );

    let graph = ScipGraphBuilder::build_from_directory(&temp_dir).unwrap();
    let edges = edges_between(&graph, "src/b.ts#bar", "src/a.ts#foo");
    assert_eq!(
        edges.len(),
        1,
        "a genuine call must create exactly one edge"
    );
    assert_eq!(edges[0].0, EdgeKind::Calls);
    assert_eq!(edges[0].1, EdgeConfidence::Extracted);
    assert_eq!(
        edges[0].2, 5,
        "call site must be the line of the actual call"
    );

    let _ = fs::remove_dir_all(&temp_dir);
}

#[test]
fn test_ast_fallback_type_only_use_is_type_reference() {
    let temp_dir = write_fixture(
        "typeuse",
        &[
            (
                "src/widget.types.ts",
                "export interface WidgetConfig {\n    size: number;\n}\n",
            ),
            (
                "src/b.ts",
                "import { WidgetConfig } from \"./widget.types\";\n\nexport function bar(cfg: WidgetConfig): number {\n    return cfg.size;\n}\n",
            ),
        ],
    );

    let graph = ScipGraphBuilder::build_from_directory(&temp_dir).unwrap();
    let edges = edges_between(&graph, "src/b.ts#bar", "src/widget.types.ts#WidgetConfig");
    assert_eq!(edges.len(), 1, "a type annotation use must create one edge");
    assert_eq!(edges[0].0, EdgeKind::ReferencesType);
    assert_eq!(edges[0].1, EdgeConfidence::Extracted);
    assert_eq!(edges[0].2, 3, "call site must be the line of the type use");

    let _ = fs::remove_dir_all(&temp_dir);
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
