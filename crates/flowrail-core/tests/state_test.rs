use flowrail_core::graph::{
    CodebaseGraph, EdgeConfidence, EdgeKind, NodeRole, SemanticEdge, SemanticNode,
};
use flowrail_core::slicer::{
    BlastRadiusReport, BlastRiskLevel, CorridorGate, CorridorPlan, ExternalDependent, GateStatus,
    SliceIntent,
};
use flowrail_core::state::{CorridorSession, SessionPhase};
use std::fs;
use std::path::PathBuf;

struct TempDirGuard(PathBuf);

impl TempDirGuard {
    fn new(prefix: &str) -> Self {
        let path = std::env::temp_dir().join(format!(
            "{}_{}_{}",
            prefix,
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).unwrap();
        Self(path)
    }

    fn path(&self) -> &std::path::Path {
        &self.0
    }
}

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn test_state_machine_contagion_barrier_and_rollback() {
    let guard = TempDirGuard::new("flowrail_state_test");
    let temp_dir = guard.path().to_path_buf();
    fs::create_dir_all(temp_dir.join("src/tax")).unwrap();
    fs::create_dir_all(temp_dir.join("src/invoicing")).unwrap();

    let tax_file = temp_dir.join("src/tax/types.ts");
    let original_tax_code = "export interface TaxCalculationResult { vat: number; }\n";
    fs::write(&tax_file, original_tax_code).unwrap();

    let gate0_node = SemanticNode {
        symbol_id: "src/tax/types.ts#TaxCalculationResult".to_string(),
        display_name: "TaxCalculationResult".to_string(),
        file_path: "src/tax/types.ts".to_string(),
        byte_range: (0, 50),
        line_range: (1, 3),
        role: NodeRole::ContractDefinition,
        signature_hash: "hash_orig".to_string(),
        mutates_domain_state: false,
        is_exported: true,
    };

    let ext_dep = ExternalDependent {
        symbol_id: "src/invoicing/invoice.ts#generateInvoice".to_string(),
        file_path: "src/invoicing/invoice.ts".to_string(),
        call_site_line: 10,
        edge_kind: EdgeKind::ReferencesType,
        confidence: EdgeConfidence::Extracted,
    };

    let mut graph = CodebaseGraph::new();
    graph.add_node(gate0_node.clone());
    graph.add_node(SemanticNode {
        symbol_id: "src/invoicing/invoice.ts#generateInvoice".to_string(),
        display_name: "generateInvoice".to_string(),
        file_path: "src/invoicing/invoice.ts".to_string(),
        byte_range: (100, 180),
        line_range: (8, 20),
        role: NodeRole::BusinessLogic,
        signature_hash: "hash_invoice".to_string(),
        mutates_domain_state: false,
        is_exported: true,
    });
    graph
        .add_edge_by_symbols(
            "src/invoicing/invoice.ts#generateInvoice",
            "src/tax/types.ts#TaxCalculationResult",
            SemanticEdge::new(EdgeKind::ReferencesType, 10),
        )
        .expect("graph edge should resolve");

    let gate0 = CorridorGate {
        gate_index: 0,
        status: GateStatus::Unlocked,
        node: gate0_node,
        upstream_contracts: Vec::new(),
        downstream_in_corridor: Vec::new(),
        blast_radius: BlastRadiusReport {
            contagion_index: 1,
            risk_level: BlastRiskLevel::Moderate,
            external_dependents: vec![ext_dep],
            has_ambiguous_dependents: false,
            co_changed_files: Vec::new(),
        },
    };

    let plan = CorridorPlan {
        corridor_id: "cor_test_1".to_string(),
        intent: SliceIntent::MutateContract,
        entry_gate_symbol: "entry".to_string(),
        target_mutation_symbol: Some("src/tax/types.ts#TaxCalculationResult".to_string()),
        gates: vec![gate0],
        pruned_nodes: Vec::new(),
    };

    let mut session = CorridorSession::new(plan, temp_dir.clone());
    assert_eq!(session.phase, SessionPhase::ActiveGate(0));

    // 1. Propose edit changing contract WITHOUT acknowledging blast radius
    let mutated_code = "export interface TaxCalculationResult { vat: number; total: number; }\n";
    session
        .propose_gate_edit(
            0,
            "src/tax/types.ts",
            mutated_code,
            "hash_mutated",
            false, // acknowledge_blast_radius = false
        )
        .expect("Propose edit should succeed");

    // Advancing gate MUST fail due to contagion barrier
    let advance_result = session.advance_gate(&graph);
    assert!(
        advance_result.is_err(),
        "Advancing without acknowledging blast radius must trigger contagion barrier"
    );
    let err_msg = advance_result.unwrap_err().to_string();
    assert!(
        err_msg.contains("CONTAGION_BARRIER"),
        "Error must cite CONTAGION_BARRIER: {}",
        err_msg
    );

    // 2. Propose edit WITH acknowledging blast radius
    session
        .propose_gate_edit(
            0,
            "src/tax/types.ts",
            mutated_code,
            "hash_mutated",
            true, // acknowledge_blast_radius = true
        )
        .expect("Propose edit should succeed");

    let advance_success = session.advance_gate(&graph);
    assert!(
        advance_success.is_ok(),
        "Advancing with acknowledgment should succeed"
    );

    // Dynamic gate expansion: Gate 1 should be dynamically injected for the external dependent!
    assert_eq!(
        session.plan.gates.len(),
        2,
        "External dependent must be dynamically injected as Gate 1"
    );
    assert_eq!(session.plan.gates[0].status, GateStatus::Verified);
    assert_eq!(session.plan.gates[1].status, GateStatus::Unlocked);
    assert_eq!(session.phase, SessionPhase::ActiveGate(1));

    // The dynamically injected gate must carry the dependent's real graph metadata
    let injected = &session.plan.gates[1];
    assert_eq!(injected.node.signature_hash, "hash_invoice");
    assert_eq!(injected.node.byte_range, (100, 180));
    assert_eq!(injected.node.line_range, (8, 20));
    assert_eq!(
        injected.upstream_contracts,
        vec!["src/tax/types.ts#TaxCalculationResult".to_string()]
    );
    assert_eq!(injected.blast_radius.contagion_index, 0);

    // 3. Rollback to Gate 0
    let restored = session
        .rollback_to_gate(0)
        .expect("Rollback should succeed");
    assert!(
        !restored.is_empty(),
        "Restored files list should not be empty"
    );
    let content_on_disk = fs::read_to_string(&tax_file).unwrap();
    assert_eq!(
        content_on_disk, original_tax_code,
        "Disk content must be restored on rollback"
    );
    assert_eq!(session.plan.gates[0].status, GateStatus::Unlocked);
    assert_eq!(session.phase, SessionPhase::ActiveGate(0));
}

const C_SYMBOL: &str = "src/c.ts#C";
const B_SYMBOL: &str = "src/b.ts#callB";
const A_SYMBOL: &str = "src/a.ts#callA";

/// Graph A -> B -> C: A calls B, B calls contract C.
fn chain_graph() -> CodebaseGraph {
    let mut graph = CodebaseGraph::new();
    graph.add_node(SemanticNode {
        symbol_id: C_SYMBOL.to_string(),
        display_name: "C".to_string(),
        file_path: "src/c.ts".to_string(),
        byte_range: (0, 30),
        line_range: (1, 1),
        role: NodeRole::ContractDefinition,
        signature_hash: "hash_c_orig".to_string(),
        mutates_domain_state: false,
        is_exported: true,
    });
    graph.add_node(SemanticNode {
        symbol_id: B_SYMBOL.to_string(),
        display_name: "callB".to_string(),
        file_path: "src/b.ts".to_string(),
        byte_range: (40, 90),
        line_range: (3, 9),
        role: NodeRole::BusinessLogic,
        signature_hash: "hash_b_real".to_string(),
        mutates_domain_state: false,
        is_exported: true,
    });
    graph.add_node(SemanticNode {
        symbol_id: A_SYMBOL.to_string(),
        display_name: "callA".to_string(),
        file_path: "src/a.ts".to_string(),
        byte_range: (10, 60),
        line_range: (2, 8),
        role: NodeRole::BusinessLogic,
        signature_hash: "hash_a_real".to_string(),
        mutates_domain_state: false,
        is_exported: true,
    });
    graph
        .add_edge_by_symbols(B_SYMBOL, C_SYMBOL, SemanticEdge::new(EdgeKind::Calls, 5))
        .expect("graph edge should resolve");
    graph
        .add_edge_by_symbols(A_SYMBOL, B_SYMBOL, SemanticEdge::new(EdgeKind::Calls, 7))
        .expect("graph edge should resolve");
    graph
}

/// Plan holding only gate C, whose blast radius lists B as external dependent —
/// the state a sliced corridor is in before dynamic expansion.
fn plan_with_only_c() -> CorridorPlan {
    CorridorPlan {
        corridor_id: "cor_chain".to_string(),
        intent: SliceIntent::MutateContract,
        entry_gate_symbol: C_SYMBOL.to_string(),
        target_mutation_symbol: Some(C_SYMBOL.to_string()),
        gates: vec![CorridorGate {
            gate_index: 0,
            status: GateStatus::Unlocked,
            node: SemanticNode {
                symbol_id: C_SYMBOL.to_string(),
                display_name: "C".to_string(),
                file_path: "src/c.ts".to_string(),
                byte_range: (0, 30),
                line_range: (1, 1),
                role: NodeRole::ContractDefinition,
                signature_hash: "hash_c_orig".to_string(),
                mutates_domain_state: false,
                is_exported: true,
            },
            upstream_contracts: Vec::new(),
            downstream_in_corridor: Vec::new(),
            blast_radius: BlastRadiusReport {
                contagion_index: 1,
                risk_level: BlastRiskLevel::Moderate,
                external_dependents: vec![ExternalDependent {
                    symbol_id: B_SYMBOL.to_string(),
                    file_path: "src/b.ts".to_string(),
                    call_site_line: 5,
                    edge_kind: EdgeKind::Calls,
                    confidence: EdgeConfidence::Extracted,
                }],
                has_ambiguous_dependents: false,
                co_changed_files: Vec::new(),
            },
        }],
        pruned_nodes: Vec::new(),
    }
}

#[test]
fn test_advance_gate_transitive_expansion_propagates_dependents() {
    let guard = TempDirGuard::new("flowrail_state_chain");
    let graph = chain_graph();
    let mut session = CorridorSession::new(plan_with_only_c(), guard.path().to_path_buf());

    // Change C, acknowledge B, advance: B is appended with real graph metadata.
    session
        .propose_gate_edit(
            0,
            "src/c.ts",
            "export interface C { v: number; w: number; }\n",
            "hash_c_mutated",
            true,
        )
        .unwrap();
    session.advance_gate(&graph).unwrap();

    assert_eq!(session.plan.gates.len(), 2, "B must be appended as gate 1");
    let gate_b = &session.plan.gates[1];
    assert_eq!(gate_b.node.symbol_id, B_SYMBOL);
    assert_eq!(gate_b.node.signature_hash, "hash_b_real");
    assert_eq!(gate_b.node.byte_range, (40, 90));
    assert_eq!(gate_b.node.line_range, (3, 9));
    assert_eq!(
        gate_b.upstream_contracts,
        vec![C_SYMBOL.to_string()],
        "B's upstream contracts must come from the graph"
    );
    // B's own external dependent A must be visible: no false safe-internal claim.
    assert_eq!(gate_b.blast_radius.contagion_index, 1);
    assert_eq!(gate_b.blast_radius.risk_level, BlastRiskLevel::Moderate);
    assert_eq!(gate_b.blast_radius.external_dependents.len(), 1);
    assert_eq!(
        gate_b.blast_radius.external_dependents[0].symbol_id,
        A_SYMBOL
    );
    assert_eq!(gate_b.blast_radius.external_dependents[0].call_site_line, 7);

    // Mutate B without acknowledging A: the contagion barrier must fire for A.
    session
        .propose_gate_edit(
            1,
            "src/b.ts",
            "export function callB(x: number) {}\n",
            "hash_b_mutated",
            false,
        )
        .unwrap();
    let blocked = session.advance_gate(&graph);
    assert!(blocked.is_err(), "A must not be skippable via gate B");
    let err_msg = blocked.unwrap_err().to_string();
    assert!(
        err_msg.contains("CONTAGION_BARRIER") && err_msg.contains(A_SYMBOL),
        "Barrier must cite A: {}",
        err_msg
    );
    assert_eq!(session.plan.gates.len(), 2);
    assert_eq!(session.phase, SessionPhase::ActiveGate(1));

    // Acknowledge A: it is appended as gate 2 with real metadata, no duplicates.
    session
        .propose_gate_edit(
            1,
            "src/b.ts",
            "export function callB(x: number) {}\n",
            "hash_b_mutated",
            true,
        )
        .unwrap();
    session.advance_gate(&graph).unwrap();

    assert_eq!(session.plan.gates.len(), 3, "A must be appended as gate 2");
    let gate_a = &session.plan.gates[2];
    assert_eq!(gate_a.node.symbol_id, A_SYMBOL);
    assert_eq!(gate_a.node.signature_hash, "hash_a_real");
    assert_eq!(gate_a.blast_radius.contagion_index, 0);
    assert_eq!(gate_a.status, GateStatus::Unlocked);
    assert_eq!(session.phase, SessionPhase::ActiveGate(2));
    let mut symbols: Vec<&str> = session
        .plan
        .gates
        .iter()
        .map(|g| g.node.symbol_id.as_str())
        .collect();
    symbols.sort_unstable();
    symbols.dedup();
    assert_eq!(
        symbols.len(),
        3,
        "expansion must not introduce duplicate gates"
    );
}

#[test]
fn test_advance_gate_unresolvable_dependent_stops_advancement() {
    let guard = TempDirGuard::new("flowrail_state_unresolved");
    // Graph knows C only; the acknowledged dependent is absent from it.
    let mut graph = CodebaseGraph::new();
    graph.add_node(SemanticNode {
        symbol_id: C_SYMBOL.to_string(),
        display_name: "C".to_string(),
        file_path: "src/c.ts".to_string(),
        byte_range: (0, 30),
        line_range: (1, 1),
        role: NodeRole::ContractDefinition,
        signature_hash: "hash_c_orig".to_string(),
        mutates_domain_state: false,
        is_exported: true,
    });

    let mut plan = plan_with_only_c();
    plan.gates[0].blast_radius.external_dependents[0].symbol_id = "src/ghost.ts#ghost".to_string();
    plan.gates[0].blast_radius.external_dependents[0].file_path = "src/ghost.ts".to_string();

    let mut session = CorridorSession::new(plan, guard.path().to_path_buf());
    session
        .propose_gate_edit(
            0,
            "src/c.ts",
            "export interface C { v: number; w: number; }\n",
            "hash_c_mutated",
            true,
        )
        .unwrap();

    let result = session.advance_gate(&graph);
    assert!(
        result.is_err(),
        "an unresolvable dependent must stop advancement"
    );
    let err_msg = result.unwrap_err().to_string();
    assert!(
        err_msg.contains("UNRESOLVED_BLAST_RADIUS"),
        "Error must declare unresolved risk: {}",
        err_msg
    );
    // Nothing was appended and the current gate was not verified.
    assert_eq!(session.plan.gates.len(), 1);
    assert_eq!(session.plan.gates[0].status, GateStatus::Unlocked);
    assert_eq!(session.phase, SessionPhase::ActiveGate(0));
}

#[test]
fn test_advance_gate_skips_dependents_already_in_plan() {
    let guard = TempDirGuard::new("flowrail_state_duplicate");
    let graph = chain_graph();
    let mut plan = plan_with_only_c();
    plan.gates.push(CorridorGate {
        gate_index: 1,
        status: GateStatus::Locked,
        node: SemanticNode {
            symbol_id: B_SYMBOL.to_string(),
            display_name: "callB".to_string(),
            file_path: "src/b.ts".to_string(),
            byte_range: (40, 90),
            line_range: (3, 9),
            role: NodeRole::BusinessLogic,
            signature_hash: "hash_b_real".to_string(),
            mutates_domain_state: false,
            is_exported: true,
        },
        upstream_contracts: vec![C_SYMBOL.to_string()],
        downstream_in_corridor: Vec::new(),
        blast_radius: BlastRadiusReport::safe_internal(),
    });

    let mut session = CorridorSession::new(plan, guard.path().to_path_buf());
    session
        .propose_gate_edit(
            0,
            "src/c.ts",
            "export interface C { v: number; w: number; }\n",
            "hash_c_mutated",
            true,
        )
        .unwrap();
    session.advance_gate(&graph).unwrap();

    assert_eq!(
        session.plan.gates.len(),
        2,
        "B is already gated; expansion must not duplicate it"
    );
    assert_eq!(session.plan.gates[0].status, GateStatus::Verified);
    assert_eq!(session.phase, SessionPhase::ActiveGate(1));
}
