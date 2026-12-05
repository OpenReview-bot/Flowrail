use serde::{Deserialize, Serialize};
use std::collections::HashMap;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExportedSymbolContract {
    pub symbol_name: String,
    pub kind: ContractKind,
    pub normalized_signature: String,
    pub signature_hash: String,
    /// Fingerprint of the return expressions a function's return type is inferred from.
    /// `Some` only when the return type is unannotated, so inference completeness is
    /// explicit instead of treating missing semantic evidence as compatibility.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub inferred_return_evidence: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ContractKind {
    Interface,
    TypeAlias,
    FunctionSignature,
    ClassPublicSurface,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum ContractDeltaKind {
    #[default]
    Cosmetic,
    CompatibleAdditive,
    Breaking,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContractDiff {
    pub previous_hash: String,
    pub current_hash: String,
    pub is_mutated: bool,
    pub is_breaking: bool,
    #[serde(default)]
    pub delta_kind: ContractDeltaKind,
    pub breaking_reasons: Vec<String>,
    pub added_symbols: Vec<String>,
    pub removed_symbols: Vec<String>,
    pub modified_symbols: Vec<String>,
}

pub type NormalizedContractEntry = (String, ContractKind, Option<String>);

pub struct ContractHasher;

impl ContractHasher {
    /// Normalizes whitespace and structural punctuation from extracted TypeScript signature strings
    /// ensuring formatting-invariant token comparison and a deterministic BLAKE3 hash.
    /// String and template literal contents are copied verbatim: their whitespace
    /// and punctuation are semantic content, not formatting.
    pub fn normalize_signature_tokens(sig: &str) -> String {
        let chars: Vec<char> = sig.chars().collect();
        let mut out = String::with_capacity(sig.len() * 2);
        let mut i = 0;
        while i < chars.len() {
            let c = chars[i];
            if c == '/' && chars.get(i + 1) == Some(&'/') {
                let end = Self::line_comment_end(&chars, i);
                Self::push_normalized_comment(&chars[i..end], &mut out);
                i = end;
            } else if c == '/' && chars.get(i + 1) == Some(&'*') {
                let end = Self::block_comment_end(&chars, i);
                Self::push_normalized_comment(&chars[i..end], &mut out);
                i = end;
            } else if matches!(c, '"' | '\'' | '`') {
                let end = Self::literal_end(&chars, i);
                out.extend(&chars[i..end]);
                i = end;
            } else if c.is_whitespace() {
                Self::push_single_space(&mut out);
                i += 1;
            } else if matches!(c, '{' | '}' | '(' | ')' | ':' | ';' | ',') {
                Self::push_single_space(&mut out);
                out.push(c);
                out.push(' ');
                i += 1;
            } else {
                out.push(c);
                i += 1;
            }
        }
        out.trim_end().to_string()
    }

    fn push_single_space(out: &mut String) {
        if !out.is_empty() && !out.ends_with(' ') {
            out.push(' ');
        }
    }

    fn line_comment_end(chars: &[char], start: usize) -> usize {
        let mut i = start + 2;
        while i < chars.len() && chars[i] != '\n' {
            i += 1;
        }
        i
    }

    fn block_comment_end(chars: &[char], start: usize) -> usize {
        let mut i = start + 2;
        while i + 1 < chars.len() {
            if chars[i] == '*' && chars[i + 1] == '/' {
                return i + 2;
            }
            i += 1;
        }
        chars.len()
    }

    fn push_normalized_comment(slice: &[char], out: &mut String) {
        for &ch in slice {
            if ch.is_whitespace() {
                Self::push_single_space(out);
            } else {
                out.push(ch);
            }
        }
    }

    /// Returns the index just past the end of the string/template literal that
    /// starts at `start` (which must be a quote character).
    fn literal_end(chars: &[char], start: usize) -> usize {
        let quote = chars[start];
        let mut i = start + 1;
        while i < chars.len() {
            match chars[i] {
                '\\' => i += 2,
                c if c == quote => return i + 1,
                '$' if quote == '`' && chars.get(i + 1) == Some(&'{') => {
                    i = Self::expression_end(chars, i + 2);
                }
                _ => i += 1,
            }
        }
        chars.len()
    }

    /// Returns the index just past the `}` closing a template `${` expression
    /// that starts at `start`; nested literals are skipped whole.
    fn expression_end(chars: &[char], start: usize) -> usize {
        let mut depth = 1;
        let mut i = start;
        while i < chars.len() && depth > 0 {
            match chars[i] {
                '{' => depth += 1,
                '}' => depth -= 1,
                '"' | '\'' | '`' => {
                    i = Self::literal_end(chars, i);
                    continue;
                }
                _ => {}
            }
            i += 1;
        }
        i
    }

    /// Computes a deterministic BLAKE3 hash over sorted normalized symbol contracts.
    pub fn hash_normalized_surface(contracts: &[ExportedSymbolContract]) -> String {
        let mut hasher = blake3::Hasher::new();
        let mut entries: Vec<(&String, String, &Option<String>)> = contracts
            .iter()
            .map(|c| {
                (
                    &c.symbol_name,
                    Self::normalize_signature_tokens(&c.normalized_signature),
                    &c.inferred_return_evidence,
                )
            })
            .collect();
        // Canonical (name, signature, evidence) order: every signature under a name feeds the
        // hash, so an overload set hashes by membership, not declaration order.
        entries.sort();

        for (name, compact, inferred_evidence) in entries {
            hasher.update(name.as_bytes());
            hasher.update(b":");
            hasher.update(compact.as_bytes());
            if let Some(evidence) = inferred_evidence {
                hasher.update(b"#inferred:");
                hasher.update(evidence.as_bytes());
            }
            hasher.update(b";");
        }
        hasher.finalize().to_hex().to_string()
    }

    /// Groups every signature declared under each symbol name (overload sets),
    /// sorted so group comparison is declaration-order insensitive.
    fn index_surface_contracts(
        contracts: &[ExportedSymbolContract],
    ) -> HashMap<&String, Vec<NormalizedContractEntry>> {
        let mut index: HashMap<&String, Vec<NormalizedContractEntry>> = HashMap::new();
        for c in contracts {
            let compact = Self::normalize_signature_tokens(&c.normalized_signature);
            index.entry(&c.symbol_name).or_default().push((
                compact,
                c.kind,
                c.inferred_return_evidence.clone(),
            ));
        }
        for group in index.values_mut() {
            group.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.2.cmp(&b.2)));
        }
        index
    }

    /// Entries of `group` not covered by `other`, accounting for duplicates.
    fn signature_set_difference<'a>(
        group: &'a [NormalizedContractEntry],
        other: &[NormalizedContractEntry],
    ) -> Vec<&'a NormalizedContractEntry> {
        let mut remaining: Vec<&NormalizedContractEntry> = other.iter().collect();
        let mut difference = Vec::new();
        for entry in group {
            if let Some(pos) = remaining.iter().position(|e| *e == entry) {
                remaining.remove(pos);
            } else {
                difference.push(entry);
            }
        }
        difference
    }

    pub fn diff_surfaces(
        before: &[ExportedSymbolContract],
        after: &[ExportedSymbolContract],
    ) -> ContractDiff {
        let previous_hash = Self::hash_normalized_surface(before);
        let current_hash = Self::hash_normalized_surface(after);

        let mut added = Vec::new();
        let mut removed = Vec::new();
        let mut modified = Vec::new();
        let mut breaking_reasons = Vec::new();

        let before_map = Self::index_surface_contracts(before);
        let after_map = Self::index_surface_contracts(after);

        for (name, group_b) in &before_map {
            let Some(group_a) = after_map.get(name) else {
                removed.push((*name).clone());
                breaking_reasons.push(format!("Removed exported symbol '{}'", name));
                continue;
            };
            if group_b == group_a {
                continue;
            }
            modified.push((*name).clone());
            if let ([(sig_b, kind_b, evidence_b)], [(sig_a, kind_a, evidence_a)]) =
                (group_b.as_slice(), group_a.as_slice())
            {
                if let Some(reason) =
                    Self::classify_symbol_change(name, *kind_b, sig_b, *kind_a, sig_a)
                {
                    breaking_reasons.push(reason);
                }
                // An inferred return type cannot be verified from the header alone, so changed return evidence is conservatively breaking.
                if evidence_b != evidence_a && evidence_a.is_some() {
                    breaking_reasons.push(format!(
                        "Function '{}' return type is inferred; its return evidence changed and compatibility cannot be verified from the signature alone",
                        name
                    ));
                }
            } else {
                // Overload-set change: a signature that disappeared was callable
                // before, so losing it breaks existing consumers.
                for (sig, _, _) in Self::signature_set_difference(group_b, group_a) {
                    breaking_reasons.push(format!(
                        "Signature '{}' was removed from exported symbol '{}'",
                        sig, name
                    ));
                }
            }
        }

        for name in after_map.keys() {
            if !before_map.contains_key(name) {
                added.push((*name).clone());
            }
        }

        added.sort();
        removed.sort();
        modified.sort();
        breaking_reasons.sort();

        let is_mutated = previous_hash != current_hash;
        let is_breaking = !breaking_reasons.is_empty();
        let delta_kind = if !is_mutated {
            ContractDeltaKind::Cosmetic
        } else if is_breaking {
            ContractDeltaKind::Breaking
        } else {
            ContractDeltaKind::CompatibleAdditive
        };

        ContractDiff {
            previous_hash,
            current_hash,
            is_mutated,
            is_breaking,
            delta_kind,
            breaking_reasons,
            added_symbols: added,
            removed_symbols: removed,
            modified_symbols: modified,
        }
    }

    /// Classifies whether a mutation to an exported symbol is a breaking change or backward-compatible.
    /// - Removing properties or parameters: BREAKING
    /// - Adding non-optional properties or required parameters: BREAKING
    /// - Adding optional properties (e.g. `foo?: string`) or optional parameters: COMPATIBLE
    /// - Changing the member set of a non-object type alias: BREAKING (no property structure proves it safe)
    fn classify_symbol_change(
        name: &str,
        kind_before: ContractKind,
        sig_before: &str,
        kind_after: ContractKind,
        sig_after: &str,
    ) -> Option<String> {
        if kind_before != kind_after {
            return Some(format!(
                "Symbol '{}' changed kind from {:?} to {:?}",
                name, kind_before, kind_after
            ));
        }

        match kind_before {
            ContractKind::Interface => Self::classify_object_change(name, sig_before, sig_after),
            ContractKind::TypeAlias => {
                Self::classify_type_alias_change(name, sig_before, sig_after)
            }
            ContractKind::FunctionSignature => {
                let (params_b, ret_b) = Self::parse_function_signature(sig_before);
                let (params_a, ret_a) = Self::parse_function_signature(sig_after);

                if ret_b != ret_a && !ret_b.is_empty() && !ret_a.is_empty() {
                    return Some(format!(
                        "Function '{}' return type changed from '{}' to '{}'",
                        name, ret_b, ret_a
                    ));
                }

                // Existing parameters must stay compatible
                for (i, param_b) in params_b.iter().enumerate() {
                    if let Some(param_a) = params_a.get(i) {
                        // The optional flag also covers default initializers, so this catches both `x?: T` -> `x: T` and default removal.
                        if param_b.1 && !param_a.1 {
                            return Some(format!(
                                "Function '{}' parameter {} became required",
                                name, param_b.0
                            ));
                        }
                        if param_b.2 != param_a.2 {
                            return Some(format!(
                                "Function '{}' parameter {} changed type from '{}' to '{}'",
                                name, param_b.0, param_b.2, param_a.2
                            ));
                        }
                    } else {
                        return Some(format!(
                            "Function '{}' parameter {} was removed",
                            name, param_b.0
                        ));
                    }
                }

                // Any new parameters in after must be optional
                if params_a.len() > params_b.len() {
                    for param_a in &params_a[params_b.len()..] {
                        if !param_a.1 {
                            return Some(format!(
                                "Required parameter '{}' was added to function '{}' without default",
                                param_a.0, name
                            ));
                        }
                    }
                }

                None
            }
            ContractKind::ClassPublicSurface => {
                // If the class signature changed, treat as breaking if methods/properties were removed
                Some(format!("Class '{}' public surface was modified", name))
            }
        }
    }

    fn classify_object_change(name: &str, sig_before: &str, sig_after: &str) -> Option<String> {
        let props_before = Self::parse_interface_properties(sig_before);
        let props_after = Self::parse_interface_properties(sig_after);

        // Any removed property is breaking
        for (prop, (opt_before, type_before)) in &props_before {
            if let Some((opt_after, type_after)) = props_after.get(prop) {
                if *opt_before && !opt_after {
                    return Some(format!(
                        "Optional property '{}' in interface '{}' became required",
                        prop, name
                    ));
                }
                if type_before != type_after {
                    return Some(format!(
                        "Property '{}' in interface '{}' changed type from '{}' to '{}'",
                        prop, name, type_before, type_after
                    ));
                }
            } else {
                return Some(format!(
                    "Property '{}' was removed from interface '{}'",
                    prop, name
                ));
            }
        }

        // Any newly added required property without '?' is breaking
        for (prop, (opt_after, _)) in &props_after {
            if !props_before.contains_key(prop) && !opt_after {
                return Some(format!(
                    "Required property '{}' was added to interface '{}' without optional marker",
                    prop, name
                ));
            }
        }

        None
    }

    fn classify_type_alias_change(name: &str, sig_before: &str, sig_after: &str) -> Option<String> {
        let expr_before = Self::alias_type_expr(sig_before);
        let expr_after = Self::alias_type_expr(sig_after);
        let object_before = expr_before.starts_with('{');
        let object_after = expr_after.starts_with('{');

        if object_before && object_after {
            return Self::classify_object_change(name, sig_before, sig_after);
        }
        if object_before != object_after {
            return Some(format!(
                "Type alias '{}' changed between object and non-object forms",
                name
            ));
        }

        // Non-object aliases expose no property structure to prove compatibility
        // from, so any change to the union member set is breaking.
        let members_before = Self::parse_union_members(expr_before);
        let members_after = Self::parse_union_members(expr_after);

        if members_before.iter().all(|m| members_after.contains(m))
            && members_after.iter().all(|m| members_before.contains(m))
        {
            return None;
        }
        if members_before.len() == 1 && members_after.len() == 1 {
            return Some(format!(
                "Type alias '{}' changed type from '{}' to '{}'",
                name, members_before[0], members_after[0]
            ));
        }
        for member in &members_before {
            if !members_after.contains(member) {
                return Some(format!(
                    "Union member '{}' was removed from type alias '{}'",
                    member, name
                ));
            }
        }
        for member in &members_after {
            if !members_before.contains(member) {
                return Some(format!(
                    "Union member '{}' was added to type alias '{}'",
                    member, name
                ));
            }
        }
        None
    }

    /// Returns the type expression after the alias assignment `=`, skipping `=`
    /// inside generic parameter lists (defaults) and the `>` of `=>`.
    fn alias_type_expr(sig: &str) -> &str {
        let bytes = sig.as_bytes();
        let mut angle_depth = 0i32;
        for (i, &b) in bytes.iter().enumerate() {
            match b {
                b'<' => angle_depth += 1,
                b'>' => angle_depth -= 1,
                b'=' if angle_depth == 0 && bytes.get(i + 1) != Some(&b'>') => {
                    return sig[i + 1..].trim().trim_end_matches(';').trim();
                }
                _ => {}
            }
        }
        sig.trim()
    }

    /// Splits a type expression into its top-level union members; `|` nested
    /// inside brackets or string literals does not split.
    fn parse_union_members(expr: &str) -> Vec<String> {
        let mut members = Vec::new();
        let mut depth = 0i32;
        let mut quote: Option<char> = None;
        let mut start = 0;
        for (i, c) in expr.char_indices() {
            if let Some(q) = quote {
                if c == q {
                    quote = None;
                }
                continue;
            }
            match c {
                '\'' | '"' | '`' => quote = Some(c),
                '(' | '[' | '{' | '<' => depth += 1,
                ')' | ']' | '}' | '>' => depth -= 1,
                '|' if depth == 0 => {
                    members.push(expr[start..i].trim().to_string());
                    start = i + 1;
                }
                _ => {}
            }
        }
        members.push(expr[start..].trim().to_string());
        members.retain(|m| !m.is_empty());
        members
    }

    fn parse_interface_properties(sig: &str) -> HashMap<String, (bool, String)> {
        let mut props = HashMap::new();
        let body = if let Some(start) = sig.find('{') {
            if let Some(end) = sig.rfind('}') {
                &sig[start + 1..end]
            } else {
                &sig[start + 1..]
            }
        } else {
            sig
        };

        for raw_line in Self::split_interface_properties(body) {
            let line = raw_line.trim();
            if line.is_empty() {
                continue;
            }
            if let Some((left, right)) = line.split_once(':') {
                let left_clean = left
                    .trim()
                    .trim_start_matches("readonly")
                    .trim_start_matches("public")
                    .trim();
                let is_optional = left_clean.ends_with('?');
                let prop_name = left_clean.trim_end_matches('?').trim().to_string();
                let type_clean = right.trim().trim_end_matches(';').trim().to_string();
                if !prop_name.is_empty() {
                    props.insert(prop_name, (is_optional, type_clean));
                }
            }
        }
        props
    }

    /// Splits an interface body on `;` and `\n` only outside string/template literals and comments.
    fn split_interface_properties(body: &str) -> Vec<&str> {
        let mut parts = Vec::new();
        let bytes = body.as_bytes();
        let mut seg_start = 0;
        let mut i = 0;
        while i < bytes.len() {
            match bytes[i] {
                b'/' if bytes.get(i + 1) == Some(&b'/') => {
                    i += 2;
                    while i < bytes.len() && bytes[i] != b'\n' {
                        i += 1;
                    }
                }
                b'/' if bytes.get(i + 1) == Some(&b'*') => {
                    i += 2;
                    while i + 1 < bytes.len() && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                        i += 1;
                    }
                    i = (i + 2).min(bytes.len());
                }
                b'"' | b'\'' | b'`' => {
                    let quote = bytes[i];
                    i += 1;
                    while i < bytes.len() {
                        if bytes[i] == b'\\' {
                            i += 2;
                        } else if bytes[i] == quote {
                            i += 1;
                            break;
                        } else {
                            i += 1;
                        }
                    }
                }
                b';' | b'\n' => {
                    parts.push(&body[seg_start..i]);
                    i += 1;
                    seg_start = i;
                }
                _ => i += 1,
            }
        }
        if seg_start <= body.len() {
            parts.push(&body[seg_start..]);
        }
        parts
    }

    fn parse_function_signature(sig: &str) -> (Vec<(String, bool, String)>, String) {
        let mut params = Vec::new();

        if let Some(open_paren) = sig.find('(')
            && let Some(close_paren) = sig.rfind(')')
        {
            let param_str = &sig[open_paren + 1..close_paren];
            let after_paren = &sig[close_paren + 1..];
            let ret_type = if let Some((_, r)) = after_paren.split_once(':') {
                r.trim().trim_end_matches('{').trim().to_string()
            } else {
                String::new()
            };

            for raw_param in param_str.split(',') {
                let param = raw_param.trim();
                if param.is_empty() {
                    continue;
                }
                let is_optional = param.contains('?') || param.contains('=');
                if let Some((name_part, type_part)) = param.split_once(':') {
                    let name = name_part.trim().trim_end_matches('?').trim().to_string();
                    let typ = type_part.split('=').next().unwrap_or("").trim().to_string();
                    params.push((name, is_optional, typ));
                } else {
                    params.push((param.to_string(), is_optional, String::new()));
                }
            }
            return (params, ret_type);
        }
        (params, String::new())
    }
}
