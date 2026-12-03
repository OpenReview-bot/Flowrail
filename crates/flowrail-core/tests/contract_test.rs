use flowrail_core::contract::{
    ContractDeltaKind, ContractHasher, ContractKind, ExportedSymbolContract,
};

#[test]
fn test_contract_hasher_whitespace_invariance() {
    let contract_a = vec![ExportedSymbolContract {
        symbol_name: "TaxCalculationResult".to_string(),
        kind: ContractKind::Interface,
        normalized_signature: "interface TaxCalculationResult { vat: number; total: number; }"
            .to_string(),
        signature_hash: "".to_string(),
    }];

    let contract_b = vec![ExportedSymbolContract {
        symbol_name: "TaxCalculationResult".to_string(),
        kind: ContractKind::Interface,
        normalized_signature:
            "interface   TaxCalculationResult  {\n  vat: number;\n  total: number;\n}".to_string(),
        signature_hash: "".to_string(),
    }];

    let hash_a = ContractHasher::hash_normalized_surface(&contract_a);
    let hash_b = ContractHasher::hash_normalized_surface(&contract_b);

    assert_eq!(
        hash_a, hash_b,
        "Signatures differing only in whitespace must produce identical hash"
    );
}

#[test]
fn test_contract_hasher_diff_detection() {
    let before = vec![ExportedSymbolContract {
        symbol_name: "TaxCalculationResult".to_string(),
        kind: ContractKind::Interface,
        normalized_signature: "interface TaxCalculationResult { vat: number; total: number; }"
            .to_string(),
        signature_hash: "hash_before".to_string(),
    }];

    let after = vec![ExportedSymbolContract {
        symbol_name: "TaxCalculationResult".to_string(),
        kind: ContractKind::Interface,
        normalized_signature:
            "interface TaxCalculationResult { vat: number; total: number; compound: boolean; }"
                .to_string(),
        signature_hash: "hash_after".to_string(),
    }];

    let diff = ContractHasher::diff_surfaces(&before, &after);
    assert!(diff.is_mutated);
    assert!(
        diff.is_breaking,
        "Adding required property is a breaking change"
    );
    assert_eq!(diff.delta_kind, ContractDeltaKind::Breaking);
    assert_eq!(
        diff.modified_symbols,
        vec!["TaxCalculationResult".to_string()]
    );
    assert!(diff.added_symbols.is_empty());
    assert!(diff.removed_symbols.is_empty());
}

#[test]
fn test_contract_compatible_optional_property() {
    let before = vec![ExportedSymbolContract {
        symbol_name: "UserProfile".to_string(),
        kind: ContractKind::Interface,
        normalized_signature: "interface UserProfile { id: string; name: string; }".to_string(),
        signature_hash: "hash_user_1".to_string(),
    }];

    let after = vec![ExportedSymbolContract {
        symbol_name: "UserProfile".to_string(),
        kind: ContractKind::Interface,
        normalized_signature: "interface UserProfile { id: string; name: string; bio?: string; }"
            .to_string(),
        signature_hash: "hash_user_2".to_string(),
    }];

    let diff = ContractHasher::diff_surfaces(&before, &after);
    assert!(diff.is_mutated);
    assert!(
        !diff.is_breaking,
        "Adding optional property bio?: string is backward-compatible"
    );
    assert_eq!(diff.delta_kind, ContractDeltaKind::CompatibleAdditive);
    assert!(diff.breaking_reasons.is_empty());
}

#[test]
fn test_contract_compatible_function_optional_parameter() {
    let before = vec![ExportedSymbolContract {
        symbol_name: "fetchUser".to_string(),
        kind: ContractKind::FunctionSignature,
        normalized_signature: "function fetchUser(userId: string): Promise<User>".to_string(),
        signature_hash: "hash_fn_1".to_string(),
    }];

    let after = vec![ExportedSymbolContract {
        symbol_name: "fetchUser".to_string(),
        kind: ContractKind::FunctionSignature,
        normalized_signature: "function fetchUser(userId: string, cache?: boolean): Promise<User>"
            .to_string(),
        signature_hash: "hash_fn_2".to_string(),
    }];

    let diff = ContractHasher::diff_surfaces(&before, &after);
    assert!(diff.is_mutated);
    assert!(
        !diff.is_breaking,
        "Adding optional parameter cache?: boolean is backward-compatible"
    );
}

#[test]
fn test_contract_breaking_optional_parameter_becomes_required() {
    let before = vec![ExportedSymbolContract {
        symbol_name: "f".to_string(),
        kind: ContractKind::FunctionSignature,
        normalized_signature: "function f(x?: number): void".to_string(),
        signature_hash: "hash_fn_1".to_string(),
    }];

    let after = vec![ExportedSymbolContract {
        symbol_name: "f".to_string(),
        kind: ContractKind::FunctionSignature,
        normalized_signature: "function f(x: number): void".to_string(),
        signature_hash: "hash_fn_2".to_string(),
    }];

    let diff = ContractHasher::diff_surfaces(&before, &after);
    assert!(diff.is_mutated);
    assert!(
        diff.is_breaking,
        "Changing x?: number to x: number breaks existing callers that omit the argument"
    );
    assert_eq!(diff.delta_kind, ContractDeltaKind::Breaking);
    assert!(
        diff.breaking_reasons
            .iter()
            .any(|r| r.contains("became required")),
        "Expected a became-required breaking reason, got: {:?}",
        diff.breaking_reasons
    );
}

#[test]
fn test_contract_breaking_default_initializer_removed() {
    let before = vec![ExportedSymbolContract {
        symbol_name: "f".to_string(),
        kind: ContractKind::FunctionSignature,
        normalized_signature: "function f(x: number = 5): void".to_string(),
        signature_hash: "hash_fn_1".to_string(),
    }];

    let after = vec![ExportedSymbolContract {
        symbol_name: "f".to_string(),
        kind: ContractKind::FunctionSignature,
        normalized_signature: "function f(x: number): void".to_string(),
        signature_hash: "hash_fn_2".to_string(),
    }];

    let diff = ContractHasher::diff_surfaces(&before, &after);
    assert!(diff.is_mutated);
    assert!(
        diff.is_breaking,
        "Removing a default initializer makes the parameter required and breaks callers that omit it"
    );
    assert_eq!(diff.delta_kind, ContractDeltaKind::Breaking);
}

#[test]
fn test_contract_compatible_required_parameter_becomes_optional() {
    let before = vec![ExportedSymbolContract {
        symbol_name: "f".to_string(),
        kind: ContractKind::FunctionSignature,
        normalized_signature: "function f(x: number): void".to_string(),
        signature_hash: "hash_fn_1".to_string(),
    }];

    let after = vec![ExportedSymbolContract {
        symbol_name: "f".to_string(),
        kind: ContractKind::FunctionSignature,
        normalized_signature: "function f(x?: number): void".to_string(),
        signature_hash: "hash_fn_2".to_string(),
    }];

    let diff = ContractHasher::diff_surfaces(&before, &after);
    assert!(diff.is_mutated);
    assert!(
        !diff.is_breaking,
        "Widening x: number to x?: number keeps existing callers valid"
    );
    assert_eq!(diff.delta_kind, ContractDeltaKind::CompatibleAdditive);
    assert!(diff.breaking_reasons.is_empty());
}

#[test]
fn test_contract_compatible_trailing_default_parameter_added() {
    let before = vec![ExportedSymbolContract {
        symbol_name: "fetchUser".to_string(),
        kind: ContractKind::FunctionSignature,
        normalized_signature: "function fetchUser(userId: string): Promise<User>".to_string(),
        signature_hash: "hash_fn_1".to_string(),
    }];

    let after = vec![ExportedSymbolContract {
        symbol_name: "fetchUser".to_string(),
        kind: ContractKind::FunctionSignature,
        normalized_signature:
            "function fetchUser(userId: string, retries: number = 3): Promise<User>".to_string(),
        signature_hash: "hash_fn_2".to_string(),
    }];

    let diff = ContractHasher::diff_surfaces(&before, &after);
    assert!(diff.is_mutated);
    assert!(
        !diff.is_breaking,
        "Appending a parameter with a default value is backward-compatible"
    );
    assert!(diff.breaking_reasons.is_empty());
}

#[test]
fn test_diff_surfaces_punctuation_spacing_invariance() {
    let before = vec![ExportedSymbolContract {
        symbol_name: "CalculateTaxPayload".to_string(),
        kind: ContractKind::Interface,
        normalized_signature: "interface CalculateTaxPayload { id: string; amount: number; }"
            .to_string(),
        signature_hash: "".to_string(),
    }];

    let after = vec![ExportedSymbolContract {
        symbol_name: "CalculateTaxPayload".to_string(),
        kind: ContractKind::Interface,
        normalized_signature: "interface CalculateTaxPayload { id : string ; amount : number ; }"
            .to_string(),
        signature_hash: "".to_string(),
    }];

    let diff = ContractHasher::diff_surfaces(&before, &after);
    assert!(
        !diff.is_mutated,
        "Formatting spacing around punctuation must not mutate contract"
    );
    assert!(
        diff.modified_symbols.is_empty(),
        "Formatting spacing around punctuation must not mark symbol as modified"
    );
    assert!(!diff.is_breaking);
    assert_eq!(diff.delta_kind, ContractDeltaKind::Cosmetic);
}
