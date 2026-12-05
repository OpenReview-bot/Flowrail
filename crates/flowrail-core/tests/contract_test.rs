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
        inferred_return_evidence: None,
    }];

    let contract_b = vec![ExportedSymbolContract {
        symbol_name: "TaxCalculationResult".to_string(),
        kind: ContractKind::Interface,
        normalized_signature:
            "interface   TaxCalculationResult  {\n  vat: number;\n  total: number;\n}".to_string(),
        signature_hash: "".to_string(),
        inferred_return_evidence: None,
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
        inferred_return_evidence: None,
    }];

    let after = vec![ExportedSymbolContract {
        symbol_name: "TaxCalculationResult".to_string(),
        kind: ContractKind::Interface,
        normalized_signature:
            "interface TaxCalculationResult { vat: number; total: number; compound: boolean; }"
                .to_string(),
        signature_hash: "hash_after".to_string(),
        inferred_return_evidence: None,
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
        inferred_return_evidence: None,
    }];

    let after = vec![ExportedSymbolContract {
        symbol_name: "UserProfile".to_string(),
        kind: ContractKind::Interface,
        normalized_signature: "interface UserProfile { id: string; name: string; bio?: string; }"
            .to_string(),
        signature_hash: "hash_user_2".to_string(),
        inferred_return_evidence: None,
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
        inferred_return_evidence: None,
    }];

    let after = vec![ExportedSymbolContract {
        symbol_name: "fetchUser".to_string(),
        kind: ContractKind::FunctionSignature,
        normalized_signature: "function fetchUser(userId: string, cache?: boolean): Promise<User>"
            .to_string(),
        signature_hash: "hash_fn_2".to_string(),
        inferred_return_evidence: None,
    }];

    let diff = ContractHasher::diff_surfaces(&before, &after);
    assert!(diff.is_mutated);
    assert!(
        !diff.is_breaking,
        "Adding optional parameter cache?: boolean is backward-compatible"
    );
}

fn type_alias_contract(sig: &str) -> Vec<ExportedSymbolContract> {
    vec![ExportedSymbolContract {
        symbol_name: "Status".to_string(),
        kind: ContractKind::TypeAlias,
        normalized_signature: sig.to_string(),
        signature_hash: "".to_string(),
        inferred_return_evidence: None,
    }]
}

#[test]
fn test_contract_hasher_string_literal_whitespace_is_semantic() {
    let hash_a = ContractHasher::hash_normalized_surface(&type_alias_contract(
        "export type Status = \"a b\";",
    ));
    let hash_b = ContractHasher::hash_normalized_surface(&type_alias_contract(
        "export type Status = \"a  b\";",
    ));
    assert_ne!(
        hash_a, hash_b,
        "Whitespace inside a string literal is semantic and must change the hash"
    );

    let diff = ContractHasher::diff_surfaces(
        &type_alias_contract("export type Status = \"a b\";"),
        &type_alias_contract("export type Status = \"a  b\";"),
    );
    assert!(diff.is_mutated);
    assert_eq!(diff.modified_symbols, vec!["Status".to_string()]);
}

#[test]
fn test_contract_hasher_string_literal_punctuation_is_semantic() {
    let hash_a = ContractHasher::hash_normalized_surface(&type_alias_contract(
        "export type Status = \"a;b\";",
    ));
    let hash_b = ContractHasher::hash_normalized_surface(&type_alias_contract(
        "export type Status = \"a ; b\";",
    ));
    assert_ne!(
        hash_a, hash_b,
        "Punctuation inside a string literal must not be re-spaced by normalization"
    );

    let hash_c = ContractHasher::hash_normalized_surface(&type_alias_contract(
        "export type Status = 'a:b';",
    ));
    let hash_d = ContractHasher::hash_normalized_surface(&type_alias_contract(
        "export type Status = 'a : b';",
    ));
    assert_ne!(
        hash_c, hash_d,
        "Punctuation inside a single-quoted literal must be preserved verbatim"
    );
}

#[test]
fn test_contract_hasher_string_literal_escapes_preserved() {
    // The escaped quote must not end the literal early: the double space after
    // it is literal content, so the two signatures are semantically distinct.
    let hash_a = ContractHasher::hash_normalized_surface(&type_alias_contract(
        "export type Status = \"a\\\"b c\";",
    ));
    let hash_b = ContractHasher::hash_normalized_surface(&type_alias_contract(
        "export type Status = \"a\\\"b  c\";",
    ));
    assert_ne!(
        hash_a, hash_b,
        "Escaped quotes must not terminate a string literal during normalization"
    );
}

#[test]
fn test_contract_hasher_template_literal_contents_preserved() {
    let hash_a = ContractHasher::hash_normalized_surface(&type_alias_contract(
        "export type Status = `a b`;",
    ));
    let hash_b = ContractHasher::hash_normalized_surface(&type_alias_contract(
        "export type Status = `a  b`;",
    ));
    assert_ne!(
        hash_a, hash_b,
        "Whitespace inside a template literal is semantic and must change the hash"
    );

    let hash_c = ContractHasher::hash_normalized_surface(&type_alias_contract(
        "export type Status = `x ${y} z`;",
    ));
    let hash_d = ContractHasher::hash_normalized_surface(&type_alias_contract(
        "export type Status = `x ${y}  z`;",
    ));
    assert_ne!(
        hash_c, hash_d,
        "Template literal text around interpolations must be preserved verbatim"
    );
}

#[test]
fn test_contract_hasher_formatting_outside_literals_remains_cosmetic() {
    let hash_a = ContractHasher::hash_normalized_surface(&type_alias_contract(
        "export type Status = \"a b\";",
    ));
    let hash_b = ContractHasher::hash_normalized_surface(&type_alias_contract(
        "export  type  Status  =  \"a b\" ;",
    ));
    assert_eq!(
        hash_a, hash_b,
        "Formatting-only differences outside literals must stay cosmetic"
    );

    let normalized = ContractHasher::normalize_signature_tokens("export type Status = \"a  b\";");
    assert_eq!(normalized, "export type Status = \"a  b\" ;");
}

#[test]
fn test_contract_breaking_optional_parameter_becomes_required() {
    let before = vec![ExportedSymbolContract {
        symbol_name: "f".to_string(),
        kind: ContractKind::FunctionSignature,
        normalized_signature: "function f(x?: number): void".to_string(),
        signature_hash: "hash_fn_1".to_string(),
        inferred_return_evidence: None,
    }];

    let after = vec![ExportedSymbolContract {
        symbol_name: "f".to_string(),
        kind: ContractKind::FunctionSignature,
        normalized_signature: "function f(x: number): void".to_string(),
        signature_hash: "hash_fn_2".to_string(),
        inferred_return_evidence: None,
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
        inferred_return_evidence: None,
    }];

    let after = vec![ExportedSymbolContract {
        symbol_name: "f".to_string(),
        kind: ContractKind::FunctionSignature,
        normalized_signature: "function f(x: number): void".to_string(),
        signature_hash: "hash_fn_2".to_string(),
        inferred_return_evidence: None,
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
        inferred_return_evidence: None,
    }];

    let after = vec![ExportedSymbolContract {
        symbol_name: "f".to_string(),
        kind: ContractKind::FunctionSignature,
        normalized_signature: "function f(x?: number): void".to_string(),
        signature_hash: "hash_fn_2".to_string(),
        inferred_return_evidence: None,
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
        inferred_return_evidence: None,
    }];

    let after = vec![ExportedSymbolContract {
        symbol_name: "fetchUser".to_string(),
        kind: ContractKind::FunctionSignature,
        normalized_signature:
            "function fetchUser(userId: string, retries: number = 3): Promise<User>".to_string(),
        signature_hash: "hash_fn_2".to_string(),
        inferred_return_evidence: None,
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
fn test_diff_surfaces_inferred_return_evidence_change_is_breaking() {
    let before = vec![ExportedSymbolContract {
        symbol_name: "f".to_string(),
        kind: ContractKind::FunctionSignature,
        normalized_signature: "function f()".to_string(),
        signature_hash: "hash_fn_1".to_string(),
        inferred_return_evidence: Some("evidence_number".to_string()),
    }];

    let after = vec![ExportedSymbolContract {
        symbol_name: "f".to_string(),
        kind: ContractKind::FunctionSignature,
        normalized_signature: "function f()".to_string(),
        signature_hash: "hash_fn_1".to_string(),
        inferred_return_evidence: Some("evidence_string".to_string()),
    }];

    let diff = ContractHasher::diff_surfaces(&before, &after);
    assert!(diff.is_mutated);
    assert!(
        diff.is_breaking,
        "Changed return evidence for an inferred return type must be conservatively breaking"
    );
    assert_eq!(diff.delta_kind, ContractDeltaKind::Breaking);
    assert_eq!(diff.modified_symbols, vec!["f".to_string()]);
    assert!(
        diff.breaking_reasons.iter().any(|r| r.contains("inferred")),
        "Breaking reason must name the unverifiable inferred return: {:?}",
        diff.breaking_reasons
    );
}

#[test]
fn test_diff_surfaces_inferred_return_evidence_unchanged_is_cosmetic() {
    let contract = vec![ExportedSymbolContract {
        symbol_name: "f".to_string(),
        kind: ContractKind::FunctionSignature,
        normalized_signature: "function f()".to_string(),
        signature_hash: "hash_fn_1".to_string(),
        inferred_return_evidence: Some("evidence_number".to_string()),
    }];

    let diff = ContractHasher::diff_surfaces(&contract, &contract);
    assert!(!diff.is_mutated);
    assert!(!diff.is_breaking);
    assert_eq!(diff.delta_kind, ContractDeltaKind::Cosmetic);
}

#[test]
fn test_hash_normalized_surface_includes_inferred_return_evidence() {
    let make = |evidence: &str| {
        vec![ExportedSymbolContract {
            symbol_name: "f".to_string(),
            kind: ContractKind::FunctionSignature,
            normalized_signature: "function f()".to_string(),
            signature_hash: "".to_string(),
            inferred_return_evidence: Some(evidence.to_string()),
        }]
    };

    let hash_a = ContractHasher::hash_normalized_surface(&make("evidence_number"));
    let hash_b = ContractHasher::hash_normalized_surface(&make("evidence_string"));
    assert_ne!(
        hash_a, hash_b,
        "Surface hash must change when inferred return evidence changes"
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
        inferred_return_evidence: None,
    }];

    let after = vec![ExportedSymbolContract {
        symbol_name: "CalculateTaxPayload".to_string(),
        kind: ContractKind::Interface,
        normalized_signature: "interface CalculateTaxPayload { id : string ; amount : number ; }"
            .to_string(),
        signature_hash: "".to_string(),
        inferred_return_evidence: None,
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

#[test]
fn test_contract_hasher_apostrophe_in_comment_does_not_start_literal() {
    let sig_a = "interface Foo { /* don't break */ a: string; }";
    let sig_b = "interface Foo { /* don't break */   a :  string ; }";
    assert_eq!(
        ContractHasher::normalize_signature_tokens(sig_a),
        ContractHasher::normalize_signature_tokens(sig_b),
        "Whitespace after an apostrophe inside a block comment must normalize away"
    );

    let line_a = "interface Foo {\n  // won't fail\n  a: string;\n}";
    let line_b = "interface Foo {\n  // won't fail\n    a :   string ;\n}";
    assert_eq!(
        ContractHasher::normalize_signature_tokens(line_a),
        ContractHasher::normalize_signature_tokens(line_b),
        "Whitespace after an apostrophe inside a line comment must normalize away"
    );
}

#[test]
fn test_diff_surfaces_multiline_template_literal_property_is_breaking() {
    let before = vec![ExportedSymbolContract {
        symbol_name: "Status".to_string(),
        kind: ContractKind::Interface,
        normalized_signature: "interface Status { value: `a\nb`; }".to_string(),
        signature_hash: String::new(),
        inferred_return_evidence: None,
    }];
    let same = vec![ExportedSymbolContract {
        symbol_name: "Status".to_string(),
        kind: ContractKind::Interface,
        normalized_signature: "interface Status { value: `a\nb`; }".to_string(),
        signature_hash: String::new(),
        inferred_return_evidence: None,
    }];
    let changed = vec![ExportedSymbolContract {
        symbol_name: "Status".to_string(),
        kind: ContractKind::Interface,
        normalized_signature: "interface Status { value: `a\nc`; }".to_string(),
        signature_hash: String::new(),
        inferred_return_evidence: None,
    }];

    let unchanged_diff = ContractHasher::diff_surfaces(&before, &same);
    assert!(!unchanged_diff.is_mutated);
    assert!(!unchanged_diff.is_breaking);

    let breaking_diff = ContractHasher::diff_surfaces(&before, &changed);
    assert!(breaking_diff.is_mutated);
    assert!(
        breaking_diff.is_breaking,
        "Changed continuation inside a multiline template literal property type must be breaking"
    );
}
