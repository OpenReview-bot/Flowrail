use flowrail_ts_bridge::ast_slicer::TsAstSlicer;
use std::path::Path;

#[test]
fn test_ast_slicer_extracts_contracts_and_symbols() {
    let ts_code = r#"
export interface TaxCalculationResult {
    vat: number;
    total: number;
}

export type TaxRate = number;

export function calculateTax(amount: number): TaxCalculationResult {
    const vat = amount * 0.2;
    return { vat, total: amount + vat };
}

export class OrderService {
    processOrder() {
        prisma.order.save();
    }
}
"#;

    let path = Path::new("test.ts");
    let symbols = TsAstSlicer::analyze_file(path, ts_code).expect("Should parse TS symbols");
    assert_eq!(symbols.len(), 5);

    let iface = symbols
        .iter()
        .find(|s| s.name == "TaxCalculationResult")
        .unwrap();
    assert!(iface.is_contract);
    assert!(iface.is_exported);

    let func = symbols.iter().find(|s| s.name == "calculateTax").unwrap();
    assert!(!func.is_contract);
    assert!(func.is_exported);

    let cls = symbols.iter().find(|s| s.name == "OrderService").unwrap();
    assert!(cls.mutates_state);

    let contracts =
        TsAstSlicer::extract_exported_contracts(path, ts_code).expect("Should extract contracts");
    assert_eq!(contracts.len(), 4);

    let hash1 = TsAstSlicer::compute_file_contract_hash(path, ts_code).unwrap();
    assert!(!hash1.is_empty());
}

#[test]
fn test_class_public_surface_mutation_detection() {
    let ts_before = r#"
export class TaxCalculator {
    calculate(amount: number): number {
        return amount * 0.2;
    }
}
"#;
    let ts_after_body_change_only = r#"
export class TaxCalculator {
    calculate(amount: number): number {
        // internal optimization
        const rate = 0.2;
        return amount * rate;
    }
}
"#;
    let ts_after_method_added = r#"
export class TaxCalculator {
    calculate(amount: number): number {
        return amount * 0.2;
    }
    applyDiscount(amount: number, discount: number): number {
        return amount - discount;
    }
}
"#;

    let path = Path::new("test.ts");
    let contracts_before = TsAstSlicer::extract_exported_contracts(path, ts_before).unwrap();
    let contracts_body =
        TsAstSlicer::extract_exported_contracts(path, ts_after_body_change_only).unwrap();
    let contracts_added =
        TsAstSlicer::extract_exported_contracts(path, ts_after_method_added).unwrap();

    let diff_body =
        flowrail_core::contract::ContractHasher::diff_surfaces(&contracts_before, &contracts_body);
    assert!(
        !diff_body.is_mutated,
        "Method body edit should NOT mutate class public surface"
    );

    let diff_added =
        flowrail_core::contract::ContractHasher::diff_surfaces(&contracts_before, &contracts_added);
    assert!(
        diff_added.is_mutated,
        "Adding a method MUST mutate class public surface"
    );
    assert!(
        diff_added
            .modified_symbols
            .contains(&"TaxCalculator".to_string())
    );
}

#[test]
fn test_class_base_change_mutates_contract() {
    let ts_before = r#"
export class A {
    run(): void {}
}

export class B {
}

export class C extends A {}
"#;
    let ts_after = r#"
export class A {
    run(): void {}
}

export class B {
}

export class C extends B {}
"#;

    let path = Path::new("test.ts");
    let contracts_before = TsAstSlicer::extract_exported_contracts(path, ts_before).unwrap();
    let contracts_after = TsAstSlicer::extract_exported_contracts(path, ts_after).unwrap();

    let class_c = contracts_before
        .iter()
        .find(|c| c.symbol_name == "C")
        .unwrap();
    assert!(
        class_c.normalized_signature.contains("extends A"),
        "Class surface must capture heritage, got: {}",
        class_c.normalized_signature
    );

    let diff =
        flowrail_core::contract::ContractHasher::diff_surfaces(&contracts_before, &contracts_after);
    assert!(
        diff.is_mutated,
        "Changing the base class MUST mutate the contract surface"
    );
    assert!(diff.modified_symbols.contains(&"C".to_string()));
    assert!(
        diff.is_breaking,
        "Losing inherited members via a base swap must not be classified cosmetic"
    );
    assert_eq!(
        diff.delta_kind,
        flowrail_core::contract::ContractDeltaKind::Breaking
    );
}

#[test]
fn test_class_implements_change_mutates_contract() {
    let ts_before = r#"
export interface Runner { run(): void; }
export interface Walker { walk(): void; }
export class C implements Runner {
    run(): void {}
}
"#;
    let ts_after = r#"
export interface Runner { run(): void; }
export interface Walker { walk(): void; }
export class C implements Walker {
    run(): void {}
}
"#;

    let path = Path::new("test.ts");
    let contracts_before = TsAstSlicer::extract_exported_contracts(path, ts_before).unwrap();
    let contracts_after = TsAstSlicer::extract_exported_contracts(path, ts_after).unwrap();

    let diff =
        flowrail_core::contract::ContractHasher::diff_surfaces(&contracts_before, &contracts_after);
    assert!(
        diff.is_mutated,
        "Changing the implemented interface MUST mutate the contract surface"
    );
    assert!(diff.modified_symbols.contains(&"C".to_string()));
    assert!(diff.is_breaking);
}

#[test]
fn test_class_generic_base_change_mutates_contract() {
    let ts_before = r#"
export class Repo<T> {}
export class UserRepo extends Repo<string> {}
"#;
    let ts_after = r#"
export class Repo<T> {}
export class UserRepo extends Repo<number> {}
"#;

    let path = Path::new("test.ts");
    let hash_before = TsAstSlicer::compute_file_contract_hash(path, ts_before).unwrap();
    let hash_after = TsAstSlicer::compute_file_contract_hash(path, ts_after).unwrap();
    assert_ne!(
        hash_before, hash_after,
        "Changing a generic base argument MUST change the contract hash"
    );
}

#[test]
fn test_class_heritage_formatting_only_is_cosmetic() {
    let ts_before = r#"
export class A {
    run(): void {}
}
export class C extends A {}
"#;
    let ts_after = r#"
export class A {
    run(): void {}
}
export class C
    extends A
{
}
"#;

    let path = Path::new("test.ts");
    let contracts_before = TsAstSlicer::extract_exported_contracts(path, ts_before).unwrap();
    let contracts_after = TsAstSlicer::extract_exported_contracts(path, ts_after).unwrap();

    let diff =
        flowrail_core::contract::ContractHasher::diff_surfaces(&contracts_before, &contracts_after);
    assert!(
        !diff.is_mutated,
        "Formatting-only heritage edits must NOT mutate the contract surface"
    );
    assert_eq!(
        diff.delta_kind,
        flowrail_core::contract::ContractDeltaKind::Cosmetic
    );
}

#[test]
fn test_ast_slicer_extracts_method_level_line_ranges() {
    let source = r#"export class SendLedger {
    private count = 0;

    accepted(id: string): boolean {
        this.count += 1;
        return id.length > 0;
    }

    rejected(id: string): boolean {
        return id.isEmpty;
    }
}
"#;
    let symbols = flowrail_ts_bridge::ast_slicer::TsAstSlicer::analyze_file(
        std::path::Path::new("src/send-ledger.ts"),
        source,
    )
    .expect("analyze_file should succeed");

    let cls = symbols
        .iter()
        .find(|s| s.name == "SendLedger")
        .expect("class symbol");
    let accepted = symbols
        .iter()
        .find(|s| s.name == "SendLedger.accepted")
        .expect("accepted method symbol");
    let rejected = symbols
        .iter()
        .find(|s| s.name == "SendLedger.rejected")
        .expect("rejected method symbol");

    assert_eq!(cls.line_range, (1, 12));
    assert_eq!(accepted.line_range, (4, 7));
    assert_eq!(rejected.line_range, (9, 11));
    assert!(accepted.line_range.1 < cls.line_range.1);
}

#[test]
fn test_inferred_return_type_change_is_breaking() {
    let ts_before = "export function f() { return 1; }";
    let ts_after = "export function f() { return \"x\"; }";

    let path = Path::new("test.ts");
    let contracts_before = TsAstSlicer::extract_exported_contracts(path, ts_before).unwrap();
    let contracts_after = TsAstSlicer::extract_exported_contracts(path, ts_after).unwrap();

    let diff =
        flowrail_core::contract::ContractHasher::diff_surfaces(&contracts_before, &contracts_after);
    assert!(
        diff.is_mutated,
        "Changing an inferred return from number to string must mutate the contract"
    );
    assert!(
        diff.is_breaking,
        "Inferred number-to-string return change must not be silently cleared as compatible"
    );
    assert_eq!(
        diff.delta_kind,
        flowrail_core::contract::ContractDeltaKind::Breaking
    );
    assert!(diff.modified_symbols.contains(&"f".to_string()));
}

#[test]
fn test_async_inferred_return_type_change_is_breaking() {
    let ts_before = "export async function f() { return 1; }";
    let ts_after = "export async function f() { return \"x\"; }";

    let path = Path::new("test.ts");
    let contracts_before = TsAstSlicer::extract_exported_contracts(path, ts_before).unwrap();
    let contracts_after = TsAstSlicer::extract_exported_contracts(path, ts_after).unwrap();

    let diff =
        flowrail_core::contract::ContractHasher::diff_surfaces(&contracts_before, &contracts_after);
    assert!(diff.is_mutated);
    assert!(
        diff.is_breaking,
        "Async inferred return change (Promise<number> to Promise<string>) must be breaking"
    );
}

#[test]
fn test_inferred_return_conditional_branch_change_is_breaking() {
    let ts_before = "export function f(flag: boolean) { if (flag) { return 1; } return 0; }";
    let ts_after = "export function f(flag: boolean) { if (flag) { return 1; } return \"x\"; }";

    let path = Path::new("test.ts");
    let contracts_before = TsAstSlicer::extract_exported_contracts(path, ts_before).unwrap();
    let contracts_after = TsAstSlicer::extract_exported_contracts(path, ts_after).unwrap();

    let diff =
        flowrail_core::contract::ContractHasher::diff_surfaces(&contracts_before, &contracts_after);
    assert!(diff.is_mutated);
    assert!(
        diff.is_breaking,
        "A return inside a conditional branch is part of the inferred return evidence"
    );
}

#[test]
fn test_inferred_return_internal_change_stays_cosmetic() {
    let ts_before = "export function f() { return 1; }";
    let ts_after = "export function f() { const tag = \"f\"; return 1; }";

    let path = Path::new("test.ts");
    let contracts_before = TsAstSlicer::extract_exported_contracts(path, ts_before).unwrap();
    let contracts_after = TsAstSlicer::extract_exported_contracts(path, ts_after).unwrap();

    let diff =
        flowrail_core::contract::ContractHasher::diff_surfaces(&contracts_before, &contracts_after);
    assert!(
        !diff.is_mutated,
        "A body edit that cannot affect the inferred return must stay cosmetic"
    );
    assert!(!diff.is_breaking);
    assert_eq!(
        diff.delta_kind,
        flowrail_core::contract::ContractDeltaKind::Cosmetic
    );
}

#[test]
fn test_nested_function_returns_do_not_leak_into_inferred_evidence() {
    let ts_before = "export function f() { const g = () => { return \"x\"; }; return 1; }";
    let ts_after = "export function f() { const g = () => { return 2; }; return 1; }";

    let path = Path::new("test.ts");
    let contracts_before = TsAstSlicer::extract_exported_contracts(path, ts_before).unwrap();
    let contracts_after = TsAstSlicer::extract_exported_contracts(path, ts_after).unwrap();

    let diff =
        flowrail_core::contract::ContractHasher::diff_surfaces(&contracts_before, &contracts_after);
    assert!(
        !diff.is_mutated,
        "Returns of a nested non-exported function are not the exported function's return evidence"
    );
    assert!(!diff.is_breaking);
}

#[test]
fn test_inferred_return_evidence_metadata_is_explicit() {
    let path = Path::new("test.ts");

    let inferred =
        TsAstSlicer::extract_exported_contracts(path, "export function f() { return 1; }").unwrap();
    assert_eq!(inferred.len(), 1);
    assert!(
        inferred[0].inferred_return_evidence.is_some(),
        "Unannotated exported function must carry explicit inference metadata"
    );

    let annotated =
        TsAstSlicer::extract_exported_contracts(path, "export function f(): number { return 1; }")
            .unwrap();
    assert!(
        annotated[0].inferred_return_evidence.is_none(),
        "Annotated return is fully declared by the signature and needs no inference metadata"
    );

    // Formatting inside a return expression does not change the fingerprint.
    let reformatted =
        TsAstSlicer::extract_exported_contracts(path, "export function f() { return {vat:1}; }")
            .unwrap();
    let original =
        TsAstSlicer::extract_exported_contracts(path, "export function f() { return { vat: 1 }; }")
            .unwrap();
    assert_eq!(
        original[0].inferred_return_evidence, reformatted[0].inferred_return_evidence,
        "Return-evidence fingerprint must be formatting-invariant"
    );
}

#[test]
fn test_annotated_return_body_change_stays_cosmetic() {
    let ts_before = "export function f(): number { return 1; }";
    let ts_after = "export function f(): number { return 2; }";

    let path = Path::new("test.ts");
    let contracts_before = TsAstSlicer::extract_exported_contracts(path, ts_before).unwrap();
    let contracts_after = TsAstSlicer::extract_exported_contracts(path, ts_after).unwrap();

    let diff =
        flowrail_core::contract::ContractHasher::diff_surfaces(&contracts_before, &contracts_after);
    assert!(
        !diff.is_mutated,
        "Body edit under an unchanged explicit return annotation must stay cosmetic"
    );
    assert!(!diff.is_breaking);
}
