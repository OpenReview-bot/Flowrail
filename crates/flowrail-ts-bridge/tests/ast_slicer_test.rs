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
