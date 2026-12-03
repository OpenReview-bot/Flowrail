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

fn alias_contract(name: &str, sig: &str) -> Vec<ExportedSymbolContract> {
    vec![ExportedSymbolContract {
        symbol_name: name.to_string(),
        kind: ContractKind::TypeAlias,
        normalized_signature: sig.to_string(),
        signature_hash: "".to_string(),
    }]
}

#[test]
fn test_type_alias_union_narrowing_is_breaking() {
    let before = alias_contract("Status", "type Status = 'ready' | 'done'");
    let after = alias_contract("Status", "type Status = 'ready'");

    let diff = ContractHasher::diff_surfaces(&before, &after);
    assert!(diff.is_mutated);
    assert!(
        diff.is_breaking,
        "Removing a union member must not be classified as safely additive"
    );
    assert_eq!(diff.delta_kind, ContractDeltaKind::Breaking);
    assert_eq!(diff.modified_symbols, vec!["Status".to_string()]);
    assert!(
        diff.breaking_reasons.iter().any(|r| r.contains("'done'")),
        "Breaking reasons must mention the removed member: {:?}",
        diff.breaking_reasons
    );
}

#[test]
fn test_type_alias_union_widening_is_breaking() {
    let before = alias_contract("Status", "type Status = 'ready'");
    let after = alias_contract("Status", "type Status = 'ready' | 'done'");

    let diff = ContractHasher::diff_surfaces(&before, &after);
    assert!(diff.is_mutated);
    assert!(
        diff.is_breaking,
        "Adding a union member must be classified conservatively, not as safely additive"
    );
    assert_eq!(diff.delta_kind, ContractDeltaKind::Breaking);
    assert!(
        diff.breaking_reasons.iter().any(|r| r.contains("'done'")),
        "Breaking reasons must mention the added member: {:?}",
        diff.breaking_reasons
    );
}

#[test]
fn test_type_alias_primitive_substitution_is_breaking() {
    let before = alias_contract("Id", "type Id = string");
    let after = alias_contract("Id", "type Id = number");

    let diff = ContractHasher::diff_surfaces(&before, &after);
    assert!(diff.is_mutated);
    assert!(
        diff.is_breaking,
        "Changing a primitive alias from string to number must be breaking"
    );
    assert_eq!(diff.delta_kind, ContractDeltaKind::Breaking);
    assert!(
        diff.breaking_reasons
            .iter()
            .any(|r| r.contains("string") && r.contains("number")),
        "Breaking reasons must mention both types: {:?}",
        diff.breaking_reasons
    );
}

#[test]
fn test_type_alias_generic_substitution_is_breaking() {
    let before = alias_contract("Wrapper", "type Wrapper<T> = Array<T>");
    let after = alias_contract("Wrapper", "type Wrapper<T> = Set<T>");

    let diff = ContractHasher::diff_surfaces(&before, &after);
    assert!(diff.is_mutated);
    assert!(
        diff.is_breaking,
        "Changing a generic alias target must be classified conservatively"
    );
    assert_eq!(diff.delta_kind, ContractDeltaKind::Breaking);
}

#[test]
fn test_type_alias_whitespace_only_change_is_cosmetic() {
    let before = alias_contract("Status", "type Status = 'ready' | 'done'");
    let after = alias_contract("Status", "type   Status   =\n  'ready'  |  'done'");

    let diff = ContractHasher::diff_surfaces(&before, &after);
    assert!(
        !diff.is_mutated,
        "Whitespace-only alias change must not mutate the contract"
    );
    assert!(diff.modified_symbols.is_empty());
    assert!(!diff.is_breaking);
    assert_eq!(diff.delta_kind, ContractDeltaKind::Cosmetic);
}

#[test]
fn test_type_alias_union_reorder_is_not_breaking() {
    let before = alias_contract("Status", "type Status = 'ready' | 'done'");
    let after = alias_contract("Status", "type Status = 'done' | 'ready'");

    let diff = ContractHasher::diff_surfaces(&before, &after);
    assert!(diff.is_mutated);
    assert!(
        !diff.is_breaking,
        "Reordering union members does not change the alias's type structure"
    );
    assert!(diff.breaking_reasons.is_empty());
}

#[test]
fn test_type_alias_object_optional_property_stays_compatible() {
    let before = alias_contract("Config", "type Config = { host: string; }");
    let after = alias_contract("Config", "type Config = { host: string; port?: number; }");

    let diff = ContractHasher::diff_surfaces(&before, &after);
    assert!(diff.is_mutated);
    assert!(
        !diff.is_breaking,
        "Adding an optional property to an object alias stays backward-compatible"
    );
    assert_eq!(diff.delta_kind, ContractDeltaKind::CompatibleAdditive);
}

#[test]
fn test_type_alias_object_required_property_is_breaking() {
    let before = alias_contract("Config", "type Config = { host: string; }");
    let after = alias_contract("Config", "type Config = { host: string; port: number; }");

    let diff = ContractHasher::diff_surfaces(&before, &after);
    assert!(diff.is_mutated);
    assert!(
        diff.is_breaking,
        "Adding a required property to an object alias must stay breaking"
    );
    assert_eq!(diff.delta_kind, ContractDeltaKind::Breaking);
}

#[test]
fn test_type_alias_object_to_primitive_is_breaking() {
    let before = alias_contract("Shape", "type Shape = { x: string; }");
    let after = alias_contract("Shape", "type Shape = string");

    let diff = ContractHasher::diff_surfaces(&before, &after);
    assert!(diff.is_mutated);
    assert!(
        diff.is_breaking,
        "Changing an alias between object and non-object forms must be breaking"
    );
    assert_eq!(diff.delta_kind, ContractDeltaKind::Breaking);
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
