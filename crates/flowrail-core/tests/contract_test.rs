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

fn overload(name: &str, sig: &str) -> ExportedSymbolContract {
    ExportedSymbolContract {
        symbol_name: name.to_string(),
        kind: ContractKind::FunctionSignature,
        normalized_signature: sig.to_string(),
        signature_hash: "".to_string(),
    }
}

#[test]
fn test_diff_surfaces_removed_overload_is_breaking() {
    let before = vec![
        overload("parse", "function parse(value: string): ParseResult"),
        overload("parse", "function parse(value: number): ParseResult"),
    ];
    let after = vec![overload(
        "parse",
        "function parse(value: number): ParseResult",
    )];

    let diff = ContractHasher::diff_surfaces(&before, &after);
    assert!(diff.is_mutated);
    assert!(
        diff.is_breaking,
        "Removing the string overload breaks existing string callers"
    );
    assert_eq!(diff.delta_kind, ContractDeltaKind::Breaking);
    assert_eq!(diff.modified_symbols, vec!["parse".to_string()]);
    assert!(diff.removed_symbols.is_empty());
    assert!(
        diff.breaking_reasons
            .iter()
            .any(|r| r.contains("parse") && r.contains("string")),
        "Breaking reason must name the removed overload, got: {:?}",
        diff.breaking_reasons
    );
}

#[test]
fn test_diff_surfaces_added_overload_is_compatible_additive() {
    let before = vec![overload(
        "parse",
        "function parse(value: number): ParseResult",
    )];
    let after = vec![
        overload("parse", "function parse(value: number): ParseResult"),
        overload("parse", "function parse(value: string): ParseResult"),
    ];

    let diff = ContractHasher::diff_surfaces(&before, &after);
    assert!(diff.is_mutated);
    assert!(
        !diff.is_breaking,
        "Adding an overload must not break existing callers"
    );
    assert_eq!(diff.delta_kind, ContractDeltaKind::CompatibleAdditive);
    assert_eq!(diff.modified_symbols, vec!["parse".to_string()]);
    assert!(diff.breaking_reasons.is_empty());
}

#[test]
fn test_diff_surfaces_unchanged_overload_set_is_stable() {
    let before = vec![
        overload("parse", "function parse(value: string): ParseResult"),
        overload("parse", "function parse(value: number): ParseResult"),
    ];
    // Same overload set, declarations reordered: the retained set is unchanged.
    let after = vec![
        overload("parse", "function parse(value: number): ParseResult"),
        overload("parse", "function parse(value: string): ParseResult"),
    ];

    let diff = ContractHasher::diff_surfaces(&before, &after);
    assert!(!diff.is_mutated);
    assert!(!diff.is_breaking);
    assert_eq!(diff.delta_kind, ContractDeltaKind::Cosmetic);
    assert!(diff.modified_symbols.is_empty());
}

#[test]
fn test_diff_surfaces_modified_overload_is_breaking() {
    let before = vec![
        overload("parse", "function parse(value: string): ParseResult"),
        overload("parse", "function parse(value: number): ParseResult"),
    ];
    let after = vec![
        overload("parse", "function parse(value: string): ParseResult"),
        overload("parse", "function parse(value: boolean): ParseResult"),
    ];

    let diff = ContractHasher::diff_surfaces(&before, &after);
    assert!(diff.is_mutated);
    assert!(
        diff.is_breaking,
        "Retyping the number overload to boolean removes a callable signature"
    );
    assert_eq!(diff.delta_kind, ContractDeltaKind::Breaking);
    assert_eq!(diff.modified_symbols, vec!["parse".to_string()]);
}

#[test]
fn test_hash_overload_set_membership_sensitive() {
    let both = vec![
        overload("parse", "function parse(value: string): ParseResult"),
        overload("parse", "function parse(value: number): ParseResult"),
    ];
    let reordered = vec![
        overload("parse", "function parse(value: number): ParseResult"),
        overload("parse", "function parse(value: string): ParseResult"),
    ];
    let one_removed = vec![overload(
        "parse",
        "function parse(value: number): ParseResult",
    )];

    assert_eq!(
        ContractHasher::hash_normalized_surface(&both),
        ContractHasher::hash_normalized_surface(&reordered),
        "Hash must depend on the overload set, not declaration order"
    );
    assert_ne!(
        ContractHasher::hash_normalized_surface(&both),
        ContractHasher::hash_normalized_surface(&one_removed),
        "Hash must change when an overload is removed"
    );
}
