use flowrail_core::graph::{EdgeConfidence, EdgeKind, NodeRole, SemanticNode};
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
    let advance_result = session.advance_gate();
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

    let advance_success = session.advance_gate();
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

fn make_gate(idx: usize, file: &str, symbol: &str, status: GateStatus) -> CorridorGate {
    CorridorGate {
        gate_index: idx,
        status,
        node: SemanticNode {
            symbol_id: format!("{}#{}", file, symbol),
            display_name: symbol.to_string(),
            file_path: file.to_string(),
            byte_range: (0, 30),
            line_range: (1, 2),
            role: NodeRole::BusinessLogic,
            signature_hash: format!("h{}", idx),
            mutates_domain_state: false,
            is_exported: true,
        },
        upstream_contracts: Vec::new(),
        downstream_in_corridor: Vec::new(),
        blast_radius: BlastRadiusReport::safe_internal(),
    }
}

fn three_gate_session(temp_dir: &std::path::Path) -> CorridorSession {
    let plan = CorridorPlan {
        corridor_id: "cor_rollback_49".to_string(),
        intent: SliceIntent::MutateContract,
        entry_gate_symbol: "entry".to_string(),
        target_mutation_symbol: None,
        gates: vec![
            make_gate(0, "src/a.ts", "a", GateStatus::Unlocked),
            make_gate(1, "src/b.ts", "b", GateStatus::Locked),
            make_gate(2, "src/c.ts", "c", GateStatus::Locked),
        ],
        pruned_nodes: Vec::new(),
    };
    CorridorSession::new(plan, temp_dir.to_path_buf())
}

#[test]
fn test_rollback_forward_target_rejected_without_state_change() {
    let guard = TempDirGuard::new("flowrail_state_forward_rollback");
    let temp_dir = guard.path().to_path_buf();
    fs::create_dir_all(temp_dir.join("src")).unwrap();
    let original_a = "export const a = 'original';\n";
    fs::write(temp_dir.join("src/a.ts"), original_a).unwrap();
    fs::write(temp_dir.join("src/b.ts"), "export const b = 'original';\n").unwrap();
    fs::write(temp_dir.join("src/c.ts"), "export const c = 'original';\n").unwrap();

    let mut session = three_gate_session(&temp_dir);
    assert_eq!(session.phase, SessionPhase::ActiveGate(0));

    // Forward rollback from gate 0 to gate 2 must be rejected: gates 0 and 1
    // were never proposed or verified, so rollback must not mark them Verified.
    let result = session.rollback_to_gate(2);
    assert!(result.is_err(), "Forward rollback target must be rejected");
    let err_msg = result.unwrap_err().to_string();
    assert!(
        err_msg.contains("FORWARD_ROLLBACK"),
        "Error must cite FORWARD_ROLLBACK: {}",
        err_msg
    );

    // No state may change on a rejected forward rollback.
    assert_eq!(session.plan.gates[0].status, GateStatus::Unlocked);
    assert_eq!(session.plan.gates[1].status, GateStatus::Locked);
    assert_eq!(session.plan.gates[2].status, GateStatus::Locked);
    assert_eq!(session.phase, SessionPhase::ActiveGate(0));
    assert!(session.checkpoints.is_empty());
    assert_eq!(
        fs::read_to_string(temp_dir.join("src/a.ts")).unwrap(),
        original_a
    );

    // One step forward is still forward.
    assert!(session.rollback_to_gate(1).is_err());
    assert_eq!(session.plan.gates[0].status, GateStatus::Unlocked);
    assert_eq!(session.phase, SessionPhase::ActiveGate(0));

    // Out-of-bounds targets stay rejected.
    assert!(session.rollback_to_gate(3).is_err());
}

#[test]
fn test_rollback_current_and_backward_targets_restore_checkpoints() {
    let guard = TempDirGuard::new("flowrail_state_backward_rollback");
    let temp_dir = guard.path().to_path_buf();
    fs::create_dir_all(temp_dir.join("src")).unwrap();
    let original_a = "export const a = 'original';\n";
    let original_b = "export const b = 'original';\n";
    fs::write(temp_dir.join("src/a.ts"), original_a).unwrap();
    fs::write(temp_dir.join("src/b.ts"), original_b).unwrap();
    fs::write(temp_dir.join("src/c.ts"), "export const c = 'original';\n").unwrap();

    let mut session = three_gate_session(&temp_dir);

    // Legitimately reach gate 1: propose + advance gate 0 (hash unchanged, no contagion).
    session
        .propose_gate_edit(0, "src/a.ts", "export const a = 'edited';\n", "h0", false)
        .expect("Propose edit at gate 0 should succeed");
    session
        .advance_gate()
        .expect("Advance gate 0 should succeed");
    assert_eq!(session.phase, SessionPhase::ActiveGate(1));
    assert_eq!(session.plan.gates[0].status, GateStatus::Verified);

    // Even with gate 0 verified, gate 2 is beyond the reached frontier.
    assert!(session.rollback_to_gate(2).is_err());
    assert_eq!(session.plan.gates[0].status, GateStatus::Verified);
    assert_eq!(session.plan.gates[1].status, GateStatus::Unlocked);
    assert_eq!(session.phase, SessionPhase::ActiveGate(1));

    // Current target: propose at gate 1, then roll back to gate 1 to retry it.
    session
        .propose_gate_edit(1, "src/b.ts", "export const b = 'edited';\n", "h1", false)
        .expect("Propose edit at gate 1 should succeed");
    let restored = session
        .rollback_to_gate(1)
        .expect("Rollback to the current gate should succeed");
    assert_eq!(restored.len(), 1);
    assert_eq!(
        fs::read_to_string(temp_dir.join("src/b.ts")).unwrap(),
        original_b
    );
    assert_eq!(session.plan.gates[0].status, GateStatus::Verified);
    assert_eq!(session.plan.gates[1].status, GateStatus::Unlocked);
    assert_eq!(session.phase, SessionPhase::ActiveGate(1));
    assert!(session.checkpoints.contains_key(&0));
    assert!(!session.checkpoints.contains_key(&1));

    // Backward target: roll back to gate 0, restoring its checkpointed file.
    let restored = session
        .rollback_to_gate(0)
        .expect("Backward rollback should succeed");
    assert_eq!(restored.len(), 1);
    assert_eq!(
        fs::read_to_string(temp_dir.join("src/a.ts")).unwrap(),
        original_a
    );
    assert_eq!(session.plan.gates[0].status, GateStatus::Unlocked);
    assert_eq!(session.plan.gates[1].status, GateStatus::Locked);
    assert_eq!(session.phase, SessionPhase::ActiveGate(0));
}
