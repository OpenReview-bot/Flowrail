use flowrail_core::graph::{CodebaseGraph, EdgeConfidence, EdgeKind, NodeRole};
use flowrail_ts_bridge::scip_loader::ScipGraphBuilder;
use std::fs;

fn edge_between(graph: &CodebaseGraph, from: &str, to: &str) -> Option<(EdgeKind, EdgeConfidence)> {
    let from_idx = graph.get_node_index(from)?;
    let to_idx = graph.get_node_index(to)?;
    let edge_idx = graph.graph.find_edge(from_idx, to_idx)?;
    let weight = &graph.graph[edge_idx];
    Some((weight.kind, weight.confidence))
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
fn test_build_from_directory_default_and_namespace_imports_bind_precisely() {
    let temp_dir = std::env::temp_dir().join(format!(
        "flowrail_import_binding_test_{}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&temp_dir);
    fs::create_dir_all(temp_dir.join("src")).unwrap();

    // Module with a default export (declaration form) plus several named exports.
    let widgets_code = r#"
export function one(): number { return 1; }
export function two(): number { return 2; }
export function three(): number { return 3; }
export default function defaultHandler(): number { return 0; }
"#;
    fs::write(temp_dir.join("src/widgets.ts"), widgets_code).unwrap();

    // Module whose default export is bound via `export default <identifier>`.
    let legacy_code = r#"
export function alpha(): number { return 1; }
export function beta(): number { return 2; }
function main(): number { return 3; }
export default main;
"#;
    fs::write(temp_dir.join("src/legacy.ts"), legacy_code).unwrap();

    let consumer_code = r#"
import defaultHandler from "./widgets";
import { one as uno } from "./widgets";
import * as widgets from "./widgets";
import * as unused from "./widgets";
import legacyMain from "./legacy";

export function run(): number {
    return defaultHandler() + uno() + widgets.two() + legacyMain();
}
"#;
    fs::write(temp_dir.join("src/consumer.ts"), consumer_code).unwrap();

    let graph = ScipGraphBuilder::build_from_directory(&temp_dir)
        .expect("Should build graph from directory");

    let run = "src/consumer.ts#run";
    let precise_call = Some((EdgeKind::Calls, EdgeConfidence::Extracted));

    // Default imports bind only the default export of each module.
    assert_eq!(
        edge_between(&graph, run, "src/widgets.ts#defaultHandler"),
        precise_call,
        "default import must bind the default export only"
    );
    assert_eq!(
        edge_between(&graph, run, "src/legacy.ts#main"),
        precise_call,
        "default import must bind the identifier default export only"
    );
    // Aliased named import binds the aliased export.
    assert_eq!(
        edge_between(&graph, run, "src/widgets.ts#one"),
        precise_call,
        "aliased named import must bind its named export"
    );
    // Namespace member call binds only the accessed member.
    assert_eq!(
        edge_between(&graph, run, "src/widgets.ts#two"),
        precise_call,
        "namespace member access must bind the accessed member only"
    );

    // No edge may leak to unrelated exports of either module.
    for unrelated in [
        "src/widgets.ts#three",
        "src/legacy.ts#alpha",
        "src/legacy.ts#beta",
    ] {
        assert_eq!(
            edge_between(&graph, run, unrelated),
            None,
            "no edge expected from run to unrelated export {unrelated}"
        );
    }

    // Exactly the four precise edges exist; the unused namespace adds none.
    assert_eq!(graph.edge_count(), 4);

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
