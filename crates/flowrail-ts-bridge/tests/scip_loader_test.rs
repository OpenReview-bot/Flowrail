use flowrail_core::graph::{CodebaseGraph, EdgeConfidence, EdgeKind, NodeRole};
use flowrail_core::pruning::PruningConfig;
use flowrail_core::slicer::{CorridorSlicer, SliceIntent};
use flowrail_ts_bridge::scip_loader::ScipGraphBuilder;
use std::fs;
use std::path::PathBuf;

fn edge_between(graph: &CodebaseGraph, from: &str, to: &str) -> Option<(EdgeKind, usize)> {
    let from_idx = graph.get_node_index(from)?;
    let to_idx = graph.get_node_index(to)?;
    let edge_idx = graph.graph.find_edge(from_idx, to_idx)?;
    let edge = &graph.graph[edge_idx];
    Some((edge.kind, edge.call_site_line))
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
fn test_build_from_directory_indexes_exported_arrow_functions() {
    let temp_dir = std::env::temp_dir().join(format!("flowrail_arrow_test_{}", std::process::id()));
    let _ = fs::remove_dir_all(&temp_dir);
    fs::create_dir_all(temp_dir.join("src/checkout")).unwrap();

    let service_code = r#"
export const checkout = () => {
    return 1;
};
"#;
    fs::write(
        temp_dir.join("src/checkout/checkout.service.ts"),
        service_code,
    )
    .unwrap();

    let controller_code = r#"
import { checkout } from "./checkout.service";

export class CheckoutController {
    processCheckout(): number {
        return checkout();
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

    let checkout_node = graph.get_node_by_symbol("src/checkout/checkout.service.ts#checkout");
    assert!(
        checkout_node.is_some(),
        "Exported const arrow function must be indexed as a graph node"
    );
    assert!(checkout_node.unwrap().is_exported);

    // The arrow-function node participates in call edges from its importers.
    let ctrl_idx = graph
        .get_node_index("src/checkout/checkout.controller.ts#CheckoutController")
        .expect("controller node");
    let checkout_idx = graph
        .get_node_index("src/checkout/checkout.service.ts#checkout")
        .expect("checkout node index");
    assert!(
        graph.graph.find_edge(ctrl_idx, checkout_idx).is_some(),
        "Controller must have a call edge to the arrow-function node"
    );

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
fn test_build_from_directory_distinguishes_static_and_instance_methods() {
    let temp_dir = std::env::temp_dir().join(format!(
        "flowrail_static_method_test_{}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&temp_dir);
    fs::create_dir_all(temp_dir.join("src")).unwrap();

    let code = "export class C {\n    static run(): number { return 1; }\n    run(): string { return \"x\"; }\n}\n";
    fs::write(temp_dir.join("src/c.ts"), code).unwrap();

    let graph = ScipGraphBuilder::build_from_directory(&temp_dir)
        .expect("Should build graph from directory");

    let instance = graph.get_node_by_symbol("src/c.ts#C.run");
    let static_method = graph.get_node_by_symbol("src/c.ts#C#static.run");
    assert!(
        instance.is_some(),
        "instance method C.run must exist as its own node"
    );
    assert!(
        static_method.is_some(),
        "static method C.run must exist as its own node"
    );
    assert_eq!(instance.unwrap().line_range, (3, 3));
    assert_eq!(static_method.unwrap().line_range, (2, 2));
    assert_eq!(graph.node_count(), 3, "class plus both methods");

    let _ = fs::remove_dir_all(&temp_dir);
}

#[test]
fn test_fallback_edges_resolve_static_and_instance_calls_to_correct_member() {
    let temp_dir =
        std::env::temp_dir().join(format!("flowrail_static_edge_test_{}", std::process::id()));
    let _ = fs::remove_dir_all(&temp_dir);
    fs::create_dir_all(temp_dir.join("src")).unwrap();

    let class_code = "export class C {\n    static run(): number { return 1; }\n    run(): string { return \"x\"; }\n}\n";
    fs::write(temp_dir.join("src/c.ts"), class_code).unwrap();

    let main_code = "export function callStatic(): number { return C.run(); }\nexport function callInstance(): string { const c = new C(); return c.run(); }\n";
    fs::write(temp_dir.join("src/main.ts"), main_code).unwrap();

    let graph = ScipGraphBuilder::build_from_directory(&temp_dir)
        .expect("Should build graph from directory");

    let static_idx = graph
        .get_node_index("src/c.ts#C#static.run")
        .expect("static method node must exist");
    let instance_idx = graph
        .get_node_index("src/c.ts#C.run")
        .expect("instance method node must exist");

    assert_eq!(
        graph.in_degree(static_idx),
        1,
        "C.run() must resolve to the static member only"
    );
    assert_eq!(
        graph.in_degree(instance_idx),
        1,
        "c.run() must resolve to the instance member only"
    );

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

#[test]
fn test_build_from_directory_same_file_call_edge() {
    let temp_dir =
        std::env::temp_dir().join(format!("flowrail_same_file_edge_{}", std::process::id()));
    let _ = fs::remove_dir_all(&temp_dir);
    fs::create_dir_all(temp_dir.join("src")).unwrap();

    // Issue #41 reproduction: one file, no imports, outer calls inner in the same file.
    let code = "export function inner(): number { return 1; }\n\
                export function outer(): number { return inner(); }\n\
                export function unrelated(): number { return 42; }\n";
    fs::write(temp_dir.join("src/module.ts"), code).unwrap();

    let graph = ScipGraphBuilder::build_from_directory(&temp_dir)
        .expect("Should build graph from directory");

    let (kind, line) = edge_between(&graph, "src/module.ts#outer", "src/module.ts#inner")
        .expect("outer -> inner same-file call edge must exist");
    assert_eq!(kind, EdgeKind::Calls);
    assert_eq!(line, 2, "call site must be the line of the inner() call");

    assert!(edge_between(&graph, "src/module.ts#outer", "src/module.ts#unrelated").is_none());
    assert!(edge_between(&graph, "src/module.ts#unrelated", "src/module.ts#inner").is_none());
    assert!(edge_between(&graph, "src/module.ts#inner", "src/module.ts#outer").is_none());
    assert_eq!(graph.edge_count(), 1);

    let _ = fs::remove_dir_all(&temp_dir);
}

#[test]
fn test_build_from_directory_same_file_type_private_shadow_and_string() {
    let temp_dir =
        std::env::temp_dir().join(format!("flowrail_same_file_oracle_{}", std::process::id()));
    let _ = fs::remove_dir_all(&temp_dir);
    fs::create_dir_all(temp_dir.join("src")).unwrap();

    let code = "\
export interface Config { limit: number; }\n\
\n\
function computeTax(amount: number): number { return amount * 2; }\n\
\n\
export function checkout(amount: number, cfg: Config): number {\n\
    return computeTax(amount) + cfg.limit;\n\
}\n\
\n\
export function shadowed(): number {\n\
    const computeTax = (n: number): number => n + 1;\n\
    return computeTax(10);\n\
}\n\
\n\
export function mentions(): string {\n\
    return \"computeTax Config\";\n\
}\n";
    fs::write(temp_dir.join("src/checkout.ts"), code).unwrap();

    let graph = ScipGraphBuilder::build_from_directory(&temp_dir)
        .expect("Should build graph from directory");

    // Type reference to a same-file contract in a signature.
    let (kind, line) = edge_between(&graph, "src/checkout.ts#checkout", "src/checkout.ts#Config")
        .expect("checkout -> Config same-file type edge must exist");
    assert_eq!(kind, EdgeKind::ReferencesType);
    assert_eq!(line, 5, "type reference site must be the signature line");

    // Call to a private (non-exported) same-file helper.
    let (kind, line) = edge_between(
        &graph,
        "src/checkout.ts#checkout",
        "src/checkout.ts#computeTax",
    )
    .expect("checkout -> computeTax same-file call edge must exist");
    assert_eq!(kind, EdgeKind::Calls);
    assert_eq!(
        line, 6,
        "call site must be the line of the computeTax() call"
    );

    // A local binding shadowing the top-level name must not create a false edge.
    assert!(
        edge_between(
            &graph,
            "src/checkout.ts#shadowed",
            "src/checkout.ts#computeTax"
        )
        .is_none(),
        "shadowed local computeTax must not resolve to the top-level declaration"
    );

    // A name mentioned only inside a string literal is not a reference.
    assert!(
        edge_between(
            &graph,
            "src/checkout.ts#mentions",
            "src/checkout.ts#computeTax"
        )
        .is_none()
    );
    assert!(edge_between(&graph, "src/checkout.ts#mentions", "src/checkout.ts#Config").is_none());

    assert_eq!(graph.edge_count(), 2);

    let _ = fs::remove_dir_all(&temp_dir);
}

#[test]
fn test_same_file_dependencies_flow_into_corridors() {
    let temp_dir = std::env::temp_dir().join(format!(
        "flowrail_same_file_corridor_{}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&temp_dir);
    fs::create_dir_all(temp_dir.join("src")).unwrap();

    let code = "\
function computeTax(amount: number): number { return amount * 2; }\n\
\n\
export function checkout(amount: number): number { return computeTax(amount); }\n\
\n\
export function report(amount: number): number { return checkout(amount) + 1; }\n";
    fs::write(temp_dir.join("src/orders.ts"), code).unwrap();

    let graph = ScipGraphBuilder::build_from_directory(&temp_dir)
        .expect("Should build graph from directory");
    let config = PruningConfig::default();

    let plan = CorridorSlicer::slice(
        &graph,
        "src/orders.ts#report",
        SliceIntent::ReadFlow,
        None,
        &config,
    )
    .expect("Read corridor slice should succeed");
    let gate_symbols: Vec<&str> = plan
        .gates
        .iter()
        .map(|g| g.node.symbol_id.as_str())
        .collect();
    assert!(gate_symbols.contains(&"src/orders.ts#report"));
    assert!(
        gate_symbols.contains(&"src/orders.ts#checkout"),
        "read corridor must include the same-file caller checkout, got {gate_symbols:?}"
    );
    assert!(
        gate_symbols.contains(&"src/orders.ts#computeTax"),
        "read corridor must include the same-file callee computeTax, got {gate_symbols:?}"
    );

    let plan = CorridorSlicer::slice(
        &graph,
        "src/orders.ts#report",
        SliceIntent::MutateContract,
        Some("src/orders.ts#computeTax"),
        &config,
    )
    .expect("Mutation corridor slice should succeed");
    assert_eq!(
        plan.target_mutation_symbol.as_deref(),
        Some("src/orders.ts#computeTax")
    );
    let gate_symbols: Vec<&str> = plan
        .gates
        .iter()
        .map(|g| g.node.symbol_id.as_str())
        .collect();
    assert!(
        gate_symbols.contains(&"src/orders.ts#checkout"),
        "mutation corridor must traverse the same-file caller checkout, got {gate_symbols:?}"
    );
    assert!(
        gate_symbols.contains(&"src/orders.ts#computeTax"),
        "mutation corridor must include the target computeTax, got {gate_symbols:?}"
    );

    let _ = fs::remove_dir_all(&temp_dir);
}

#[test]
fn test_same_name_interface_and_value_preserves_contract_role() {
    let temp_dir = std::env::temp_dir().join(format!(
        "flowrail_same_name_type_value_{}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&temp_dir);
    fs::create_dir_all(temp_dir.join("src")).unwrap();

    let model_path = temp_dir.join("src/model.ts");
    fs::write(
        &model_path,
        "export interface Item { id: number }\nexport const Item = (id: number): Item => ({ id });\n",
    )
    .unwrap();

    let mut graph = ScipGraphBuilder::build_from_directory(&temp_dir)
        .expect("Should build graph from directory");
    let idx = graph.symbol_to_index["src/model.ts#Item"];
    assert_eq!(
        graph.graph[idx].role,
        flowrail_core::graph::NodeRole::ContractDefinition,
        "Value declaration with the same name must not overwrite ContractDefinition"
    );
    assert_eq!(graph.graph[idx].line_range, (1, 1));

    ScipGraphBuilder::update_file_in_graph(&mut graph, &model_path, &temp_dir)
        .expect("Should incrementally update file in graph");
    let idx = graph.symbol_to_index["src/model.ts#Item"];
    assert_eq!(
        graph.graph[idx].role,
        flowrail_core::graph::NodeRole::ContractDefinition,
        "Incremental update must also preserve ContractDefinition for same-named type/value"
    );

    let _ = fs::remove_dir_all(&temp_dir);
}

#[test]
fn test_static_marker_does_not_collide_and_excludes_other_class_static_calls() {
    let temp_dir =
        std::env::temp_dir().join(format!("flowrail_static_collision_{}", std::process::id()));
    let _ = fs::remove_dir_all(&temp_dir);
    fs::create_dir_all(temp_dir.join("src")).unwrap();

    fs::write(
        temp_dir.join("src/c.ts"),
        r#"export class C {
    static run(): number { return 1; }
    "static.run"(): string { return "literal"; }
    run(): boolean { return true; }
}
export class D {
    static run(): number { return 2; }
}
export function caller(): number {
    return D.run();
}
"#,
    )
    .unwrap();

    let graph = ScipGraphBuilder::build_from_directory(&temp_dir)
        .expect("Should build graph from directory");

    assert!(graph.get_node_by_symbol("src/c.ts#C#static.run").is_some());
    assert!(graph.get_node_by_symbol("src/c.ts#C.static.run").is_some());
    assert!(graph.get_node_by_symbol("src/c.ts#C.run").is_some());

    let caller_idx = graph.get_node_index("src/c.ts#caller").unwrap();
    let instance_idx = graph.get_node_index("src/c.ts#C.run").unwrap();
    assert!(
        graph.graph.find_edge(caller_idx, instance_idx).is_none(),
        "D.run() must not create a dependency edge to C's instance method C.run"
    );

    let _ = fs::remove_dir_all(&temp_dir);
}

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
