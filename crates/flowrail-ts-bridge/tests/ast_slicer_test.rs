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
fn test_ast_slicer_extracts_variable_declared_symbols() {
    let ts_code = "export const checkout = () => 1;\n\
export const TAX_RATE = 0.2, computeTotal = function (amount: number): number { return amount * (1 + TAX_RATE); };\n\
const localHelper = () => 2;\n";

    let path = Path::new("test.ts");
    let symbols = TsAstSlicer::analyze_file(path, ts_code).expect("Should parse TS symbols");
    assert_eq!(symbols.len(), 4);

    let checkout = symbols.iter().find(|s| s.name == "checkout").unwrap();
    assert!(checkout.is_exported);
    assert!(!checkout.is_contract);
    assert_eq!(checkout.line_range, (1, 1));
    assert_eq!(
        &ts_code[checkout.byte_range.0..checkout.byte_range.1],
        "checkout = () => 1"
    );
    assert!(!checkout.signature_hash.is_empty());

    // Multiple declarators in one statement get distinct precise spans.
    let tax_rate = symbols.iter().find(|s| s.name == "TAX_RATE").unwrap();
    let compute_total = symbols.iter().find(|s| s.name == "computeTotal").unwrap();
    assert!(tax_rate.is_exported);
    assert!(compute_total.is_exported);
    assert_eq!(tax_rate.line_range, (2, 2));
    assert_eq!(
        &ts_code[tax_rate.byte_range.0..tax_rate.byte_range.1],
        "TAX_RATE = 0.2"
    );
    assert!(compute_total.byte_range.0 > tax_rate.byte_range.1);
    assert_ne!(tax_rate.signature_hash, compute_total.signature_hash);

    // Local bindings are indexed but must not become exports.
    let local = symbols.iter().find(|s| s.name == "localHelper").unwrap();
    assert!(!local.is_exported);
}

#[test]
fn test_ast_slicer_variable_symbol_mutation_and_destructuring() {
    let ts_code = "export const persistOrder = (order: unknown) => { db.save(order); };\n\
export const { destructured } = makeThing();\n";

    let path = Path::new("test.ts");
    let symbols = TsAstSlicer::analyze_file(path, ts_code).expect("Should parse TS symbols");

    let persist = symbols.iter().find(|s| s.name == "persistOrder").unwrap();
    assert!(persist.is_exported);
    assert!(persist.mutates_state);

    // Destructured bindings have no single name/span identity; skipped like contract extraction.
    assert!(symbols.iter().all(|s| s.name != "destructured"));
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
fn test_default_export_function_param_type_change_is_breaking() {
    let path = Path::new("test.ts");
    let before = "export default function f(x: number) { return x; }";
    let after = "export default function f(x: string) { return x; }";

    let contracts_before = TsAstSlicer::extract_exported_contracts(path, before).unwrap();
    assert_eq!(contracts_before.len(), 1);
    assert_eq!(contracts_before[0].symbol_name, "default");

    let contracts_after = TsAstSlicer::extract_exported_contracts(path, after).unwrap();
    assert_eq!(contracts_after.len(), 1);

    let diff =
        flowrail_core::contract::ContractHasher::diff_surfaces(&contracts_before, &contracts_after);
    assert!(
        diff.is_breaking,
        "Changed default-export parameter type MUST be breaking: {:?}",
        diff.breaking_reasons
    );
    assert!(diff.modified_symbols.contains(&"default".to_string()));
}

#[test]
fn test_default_export_removal_is_detected() {
    let path = Path::new("test.ts");
    let before = r#"
export function helper(): number { return 1; }
export default function f(x: number) { return x; }
"#;
    let after = r#"
export function helper(): number { return 1; }
"#;

    let contracts_before = TsAstSlicer::extract_exported_contracts(path, before).unwrap();
    let contracts_after = TsAstSlicer::extract_exported_contracts(path, after).unwrap();

    let diff =
        flowrail_core::contract::ContractHasher::diff_surfaces(&contracts_before, &contracts_after);
    assert!(diff.is_breaking);
    assert!(diff.removed_symbols.contains(&"default".to_string()));
}

#[test]
fn test_anonymous_default_export_function_is_extracted_and_stable() {
    let path = Path::new("test.ts");
    let source = "export default function (x: number) { return x; }";
    let changed = "export default function (x: string) { return x; }";

    let contracts = TsAstSlicer::extract_exported_contracts(path, source).unwrap();
    assert_eq!(contracts.len(), 1);
    assert_eq!(contracts[0].symbol_name, "default");

    let same = TsAstSlicer::extract_exported_contracts(path, source).unwrap();
    let diff_same = flowrail_core::contract::ContractHasher::diff_surfaces(&contracts, &same);
    assert!(!diff_same.is_mutated);

    let contracts_changed = TsAstSlicer::extract_exported_contracts(path, changed).unwrap();
    let diff_changed =
        flowrail_core::contract::ContractHasher::diff_surfaces(&contracts, &contracts_changed);
    assert!(diff_changed.is_breaking);
}

#[test]
fn test_default_export_class_surface_mutation_detection() {
    let path = Path::new("test.ts");
    let before = r#"
export default class TaxService {
    calculate(amount: number): number {
        return amount * 0.2;
    }
}
"#;
    let body_change_only = r#"
export default class TaxService {
    calculate(amount: number): number {
        const rate = 0.2;
        return amount * rate;
    }
}
"#;
    let signature_change = r#"
export default class TaxService {
    calculate(amount: string): number {
        return 0;
    }
}
"#;

    let contracts_before = TsAstSlicer::extract_exported_contracts(path, before).unwrap();
    assert_eq!(contracts_before.len(), 1);
    assert_eq!(contracts_before[0].symbol_name, "default");

    let contracts_body = TsAstSlicer::extract_exported_contracts(path, body_change_only).unwrap();
    let diff_body =
        flowrail_core::contract::ContractHasher::diff_surfaces(&contracts_before, &contracts_body);
    assert!(
        !diff_body.is_mutated,
        "Method body edit should NOT mutate default-export class surface"
    );

    let contracts_sig = TsAstSlicer::extract_exported_contracts(path, signature_change).unwrap();
    let diff_sig =
        flowrail_core::contract::ContractHasher::diff_surfaces(&contracts_before, &contracts_sig);
    assert!(diff_sig.is_mutated);
    assert!(diff_sig.is_breaking);
    assert!(diff_sig.modified_symbols.contains(&"default".to_string()));
}

#[test]
fn test_anonymous_default_export_class_is_extracted() {
    let path = Path::new("test.ts");
    let source = "export default class { greet(name: string): string { return name; } }";

    let contracts = TsAstSlicer::extract_exported_contracts(path, source).unwrap();
    assert_eq!(contracts.len(), 1);
    assert_eq!(contracts[0].symbol_name, "default");
}

#[test]
fn test_default_export_local_rename_keeps_stable_contract() {
    let path = Path::new("test.ts");

    let fn_before = "export default function f(x: number) { return x; }";
    let fn_after = "export default function g(x: number) { return x; }";
    let fn_contracts_before = TsAstSlicer::extract_exported_contracts(path, fn_before).unwrap();
    let fn_contracts_after = TsAstSlicer::extract_exported_contracts(path, fn_after).unwrap();
    let fn_diff = flowrail_core::contract::ContractHasher::diff_surfaces(
        &fn_contracts_before,
        &fn_contracts_after,
    );
    assert!(
        !fn_diff.is_mutated,
        "Renaming the local name of a default-exported function MUST NOT change its contract"
    );

    let class_before = "export default class Foo { run(): void {} }";
    let class_after = "export default class Bar { run(): void {} }";
    let class_contracts_before =
        TsAstSlicer::extract_exported_contracts(path, class_before).unwrap();
    let class_contracts_after = TsAstSlicer::extract_exported_contracts(path, class_after).unwrap();
    let class_diff = flowrail_core::contract::ContractHasher::diff_surfaces(
        &class_contracts_before,
        &class_contracts_after,
    );
    assert!(
        !class_diff.is_mutated,
        "Renaming the local name of a default-exported class MUST NOT change its contract"
    );
}

#[test]
fn test_default_export_expression_is_tracked() {
    let path = Path::new("test.ts");
    let before = "export default (x: number) => x;";
    let after = "export default (x: string) => x;";

    let contracts_before = TsAstSlicer::extract_exported_contracts(path, before).unwrap();
    assert_eq!(contracts_before.len(), 1);
    assert_eq!(contracts_before[0].symbol_name, "default");

    let contracts_after = TsAstSlicer::extract_exported_contracts(path, after).unwrap();
    let diff =
        flowrail_core::contract::ContractHasher::diff_surfaces(&contracts_before, &contracts_after);
    assert!(diff.is_mutated);
    assert!(diff.is_breaking);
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

#[test]
fn test_ast_slicer_distinguishes_static_and_instance_methods() {
    let source = "export class C {\n    static run(): number { return 1; }\n    run(): string { return \"x\"; }\n}\n";
    let symbols = flowrail_ts_bridge::ast_slicer::TsAstSlicer::analyze_file(
        std::path::Path::new("src/c.ts"),
        source,
    )
    .expect("analyze_file should succeed");

    let methods: Vec<_> = symbols.iter().filter(|s| s.name == "C.run").collect();
    assert_eq!(methods.len(), 2, "both same-name methods must be extracted");
    let static_method = methods
        .iter()
        .find(|s| s.is_static)
        .expect("one method must be marked static");
    let instance_method = methods
        .iter()
        .find(|s| !s.is_static)
        .expect("one method must be marked instance");
    assert_eq!(static_method.line_range, (2, 2));
    assert_eq!(instance_method.line_range, (3, 3));
    assert_ne!(static_method.byte_range, instance_method.byte_range);
}

#[test]
fn test_extract_exported_contracts_retains_overload_set() {
    let ts_before = r#"
export function load(value: string): string;
export function load(value: number): string;
export function load(value: unknown): string {
    return String(value);
}
"#;
    let ts_after_removed = r#"
export function load(value: number): string;
export function load(value: unknown): string {
    return String(value);
}
"#;

    let path = Path::new("test.ts");
    let contracts =
        TsAstSlicer::extract_exported_contracts(path, ts_before).expect("Should extract contracts");
    let load_contracts: Vec<_> = contracts
        .iter()
        .filter(|c| c.symbol_name == "load")
        .collect();
    assert_eq!(
        load_contracts.len(),
        2,
        "Both public overloads must be retained, got: {:?}",
        load_contracts
            .iter()
            .map(|c| &c.normalized_signature)
            .collect::<Vec<_>>()
    );
    assert!(
        load_contracts
            .iter()
            .any(|c| c.normalized_signature.contains("value: string")),
        "String overload must be present"
    );
    assert!(
        load_contracts
            .iter()
            .any(|c| c.normalized_signature.contains("value: number")),
        "Number overload must be present"
    );
    assert!(
        load_contracts
            .iter()
            .all(|c| !c.normalized_signature.contains("unknown")),
        "The implementation signature is not externally visible and must not be a contract"
    );

    let contracts_after =
        TsAstSlicer::extract_exported_contracts(path, ts_after_removed).expect("Should extract");
    let diff = flowrail_core::contract::ContractHasher::diff_surfaces(&contracts, &contracts_after);
    assert!(
        diff.is_breaking,
        "Removing the string overload must be classified breaking, got: {:?}",
        diff
    );
    assert_eq!(
        diff.delta_kind,
        flowrail_core::contract::ContractDeltaKind::Breaking
    );
}
