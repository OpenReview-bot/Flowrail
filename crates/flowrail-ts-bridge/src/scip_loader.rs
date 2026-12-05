use crate::ast_slicer::{
    ExtractedImport, ExtractedTsSymbol, ImportReferenceSite, ReferenceUse, TsAstSlicer,
};
use crate::tsconfig::TsConfigResolver;
use anyhow::{Context, Result};
use flowrail_core::graph::{
    CodebaseGraph, EdgeConfidence, EdgeKind, NodeRole, SemanticEdge, SemanticNode,
};
use protobuf::Message;
use scip::types::{Index as ScipIndex, SymbolRole, TextEncoding};
use std::collections::HashMap;
use std::fs;
use std::path::Path;

/// (byte_start, byte_end, line_start, line_end, symbol) of one SCIP definition,
/// retained so reference owners can be matched by full span, not line alone.
type OwnerSpan = (usize, usize, usize, usize, String);

/// A per-file indexing failure or partial parse found while building a graph:
/// the graph is still built, but the named file is not fully represented in it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IndexDiagnostic {
    pub file_path: String,
    pub message: String,
}

pub struct ScipGraphBuilder;

impl ScipGraphBuilder {
    /// SCIP encodes method/function parameters as `...().(paramName)`.
    /// Filtering them out keeps `search` focused on callable/type definitions.
    pub fn is_parameter_symbol(symbol: &str) -> bool {
        symbol.contains("().(") && symbol.ends_with(')')
    }

    /// Converts a SCIP (line, character) position to a byte offset in `source_text`.
    /// Columns follow the index's declared encoding: UTF-16 code units, or UTF-8
    /// byte offsets when UTF-8/unspecified. Returns None for out-of-range or
    /// malformed positions so callers can fall back to line-based matching.
    fn position_to_byte_offset(
        source_text: &str,
        line: i32,
        character: i32,
        utf16: bool,
    ) -> Option<usize> {
        if line < 0 || character < 0 {
            return None;
        }
        let mut line_start = 0usize;
        for _ in 0..line {
            line_start = source_text[line_start..].find('\n')? + line_start + 1;
        }
        let line_end = source_text[line_start..]
            .find('\n')
            .map(|i| line_start + i)
            .unwrap_or(source_text.len());
        let line_slice = &source_text[line_start..line_end];
        let character = character as usize;
        if utf16 {
            let mut units = 0usize;
            for (byte_idx, ch) in line_slice.char_indices() {
                if units == character {
                    return Some(line_start + byte_idx);
                }
                units += ch.len_utf16();
                if units > character {
                    return None;
                }
            }
            if units == character {
                return Some(line_end);
            }
            None
        } else if character <= line_slice.len() && line_slice.is_char_boundary(character) {
            Some(line_start + character)
        } else {
            None
        }
    }

    /// Byte offset of a SCIP occurrence's range start, when it can be resolved.
    fn occurrence_start_byte(source_text: &str, range: &[i32], utf16: bool) -> Option<usize> {
        Self::position_to_byte_offset(source_text, *range.first()?, *range.get(1)?, utf16)
    }

    /// Canonical graph identity for an extracted symbol. Static members get a
    /// `#static.` marker so they never collide with a same-name instance member
    /// or a literal `"static.name"` method; the display name stays `Class.method`.
    fn symbol_id_for(rel_path: &str, sym: &ExtractedTsSymbol) -> String {
        if sym.is_static
            && let Some((class_name, method_name)) = sym.name.rsplit_once('.')
        {
            return format!("{}#{}#static.{}", rel_path, class_name, method_name);
        }
        format!("{}#{}", rel_path, sym.name)
    }

    /// Whether a caller slice references a target node. Class-qualified text
    /// (`C.run` or `D.run`) is a static dispatch, so an instance member only
    /// matches receiver calls (`c.run`, `this.run`, `get().run`).
    fn slice_references(slice: &str, target: &SemanticNode) -> bool {
        if !target.display_name.contains('.') {
            return slice.contains(&target.display_name);
        }
        let is_static = target
            .symbol_id
            .split_once('#')
            .is_some_and(|(_, name)| name.contains("#static."));
        if is_static {
            return slice.contains(&target.display_name);
        }
        let method_name = target.display_name.rsplit('.').next().unwrap_or_default();
        Self::has_instance_call(slice, method_name)
    }

    fn has_instance_call(slice: &str, method_name: &str) -> bool {
        let needle = format!(".{method_name}");
        let bytes = slice.as_bytes();
        let mut start = 0;
        while let Some(rel_idx) = slice[start..].find(&needle) {
            let dot_idx = start + rel_idx;
            let after_idx = dot_idx + needle.len();
            let boundary_ok = bytes
                .get(after_idx)
                .is_none_or(|b| !b.is_ascii_alphanumeric() && *b != b'_' && *b != b'$');
            if boundary_ok {
                // Walk backwards past the receiver identifier; uppercase-initial
                // receivers (e.g. `C.run`, `D.run`) are class-qualified static calls.
                let mut r = dot_idx;
                while r > 0
                    && (bytes[r - 1].is_ascii_alphanumeric()
                        || bytes[r - 1] == b'_'
                        || bytes[r - 1] == b'$')
                {
                    r -= 1;
                }
                let is_static_receiver = r < dot_idx && bytes[r].is_ascii_uppercase();
                if !is_static_receiver {
                    return true;
                }
            }
            start = dot_idx + 1;
        }
        false
    }

    /// Loads a `index.scip` protobuf file generated by `npx @sourcegraph/scip-typescript index`
    /// and builds a complete Cross-File CodebaseGraph.
    pub fn build_from_scip_file(workspace_root: &Path, scip_path: &Path) -> Result<CodebaseGraph> {
        let raw_bytes = fs::read(scip_path)
            .with_context(|| format!("Failed to read SCIP index at {}", scip_path.display()))?;
        let scip_index = ScipIndex::parse_from_bytes(&raw_bytes)
            .context("Failed to decode SCIP protobuf payload")?;

        // SCIP columns follow the index's declared text encoding (UTF-8 when unspecified).
        let utf16 = scip_index
            .metadata
            .text_document_encoding
            .enum_value_or_default()
            == TextEncoding::UTF16;

        let mut graph = CodebaseGraph::new();
        let mut file_symbol_owner_ranges: HashMap<String, Vec<OwnerSpan>> = HashMap::new();

        // Pass 1: Register all Symbol Definitions across all indexed documents
        for doc in &scip_index.documents {
            let rel_path = doc.relative_path.clone();
            let abs_path = workspace_root.join(&rel_path);
            let source_text = fs::read_to_string(&abs_path).unwrap_or_default();
            let ast_symbols =
                TsAstSlicer::analyze_file(&abs_path, &source_text).unwrap_or_default();

            for occ in &doc.occurrences {
                let is_definition = (occ.symbol_roles & (SymbolRole::Definition as i32)) != 0;
                if !is_definition
                    || occ.symbol.starts_with("local ")
                    || Self::is_parameter_symbol(&occ.symbol)
                {
                    continue;
                }

                let start_line = occ.range.first().copied().unwrap_or(0) as usize + 1;
                // Full-range matching first: line-only matching cannot distinguish
                // declarations that share a line, so resolve by byte span when possible.
                let occ_byte = Self::occurrence_start_byte(&source_text, &occ.range, utf16);
                let occ_name = Self::short_display_name(&occ.symbol);
                let matched_ast = occ_byte
                    .and_then(|byte| {
                        ast_symbols
                            .iter()
                            .filter(|s| byte >= s.byte_range.0 && byte < s.byte_range.1)
                            .min_by_key(|s| s.byte_range.1.saturating_sub(s.byte_range.0))
                    })
                    .or_else(|| {
                        ast_symbols
                            .iter()
                            .filter(|s| {
                                start_line >= s.line_range.0 && start_line <= s.line_range.1
                            })
                            .min_by_key(|s| {
                                let name_mismatch = usize::from(s.name != occ_name);
                                (name_mismatch, s.line_range.1.saturating_sub(s.line_range.0))
                            })
                    });

                let (byte_range, line_range, role, sig_hash, mutates, is_exp) =
                    if let Some(ast_sym) = matched_ast {
                        let inferred_role = Self::classify_role(
                            &rel_path,
                            &occ.symbol,
                            ast_sym.is_contract,
                            ast_sym.mutates_state,
                        );
                        (
                            ast_sym.byte_range,
                            ast_sym.line_range,
                            inferred_role,
                            ast_sym.signature_hash.clone(),
                            ast_sym.mutates_state,
                            ast_sym.is_exported,
                        )
                    } else {
                        let role = Self::classify_role(&rel_path, &occ.symbol, false, false);
                        (
                            (0, 0),
                            (start_line, start_line + 20),
                            role,
                            blake3::hash(occ.symbol.as_bytes()).to_hex().to_string(),
                            false,
                            true,
                        )
                    };

                let node = SemanticNode {
                    symbol_id: occ.symbol.clone(),
                    display_name: Self::short_display_name(&occ.symbol),
                    file_path: rel_path.clone(),
                    byte_range,
                    line_range,
                    role,
                    signature_hash: sig_hash,
                    mutates_domain_state: mutates,
                    is_exported: is_exp,
                };

                graph.upsert_node(node);
                file_symbol_owner_ranges
                    .entry(rel_path.clone())
                    .or_default()
                    .push((
                        byte_range.0,
                        byte_range.1,
                        line_range.0,
                        line_range.1,
                        occ.symbol.clone(),
                    ));
            }
        }

        // Pass 2: Connect Cross-File Reference Edges
        for doc in &scip_index.documents {
            let rel_path = &doc.relative_path;
            let owners = match file_symbol_owner_ranges.get(rel_path) {
                Some(list) => list,
                None => continue,
            };
            let source_text = fs::read_to_string(workspace_root.join(rel_path)).unwrap_or_default();

            for occ in &doc.occurrences {
                let is_definition = (occ.symbol_roles & (SymbolRole::Definition as i32)) != 0;
                if is_definition || occ.symbol.starts_with("local ") {
                    continue;
                }

                if !graph.symbol_to_index.contains_key(&occ.symbol) {
                    continue;
                }

                let ref_line = occ.range.first().copied().unwrap_or(0) as usize + 1;
                // Byte-span owner matching first (same-line callers are otherwise
                // indistinguishable); line-based matching remains the fallback.
                let ref_byte = Self::occurrence_start_byte(&source_text, &occ.range, utf16);
                let owner = ref_byte
                    .and_then(|byte| {
                        owners
                            .iter()
                            .filter(|(b_start, b_end, _, _, _)| byte >= *b_start && byte < *b_end)
                            .min_by_key(|(b_start, b_end, _, _, _)| b_end.saturating_sub(*b_start))
                    })
                    .or_else(|| {
                        owners
                            .iter()
                            .filter(|(_, _, s_line, e_line, _)| {
                                ref_line >= *s_line && ref_line <= *e_line
                            })
                            .min_by_key(|(_, _, s_line, e_line, _)| e_line.saturating_sub(*s_line))
                    });
                if let Some((_, _, _, _, caller_symbol)) = owner
                    && caller_symbol != &occ.symbol
                {
                    let target_idx = graph.symbol_to_index[&occ.symbol];
                    let target_role = graph.graph[target_idx].role;
                    let edge_kind = if target_role == NodeRole::ContractDefinition {
                        EdgeKind::ReferencesType
                    } else if (occ.symbol_roles & (SymbolRole::WriteAccess as i32)) != 0 {
                        EdgeKind::MutatesState
                    } else {
                        EdgeKind::Calls
                    };

                    graph.add_edge_by_symbols(
                        caller_symbol,
                        &occ.symbol,
                        SemanticEdge {
                            kind: edge_kind,
                            call_site_line: ref_line,
                            is_dynamic_trace: false,
                            confidence: EdgeConfidence::Extracted,
                        },
                    );
                }
            }
        }

        Ok(graph)
    }

    /// Fast local directory scanner: walks all .ts/.tsx files and parses declarations
    /// using oxc_parser to build a valid CodebaseGraph when index.scip is not yet generated.
    pub fn build_from_directory(workspace_root: &Path) -> Result<CodebaseGraph> {
        Ok(Self::build_from_directory_with_diagnostics(workspace_root)?.0)
    }

    /// Like `build_from_directory`, but also returns per-file diagnostics: sources that
    /// failed to read or only partially parsed are reported instead of silently
    /// producing a graph that merely looks complete.
    pub fn build_from_directory_with_diagnostics(
        workspace_root: &Path,
    ) -> Result<(CodebaseGraph, Vec<IndexDiagnostic>)> {
        let mut diagnostics: Vec<IndexDiagnostic> = Vec::new();
        let mut graph = CodebaseGraph::new();
        let mut all_ts_files = Vec::new();
        Self::collect_ts_files(workspace_root, &mut all_ts_files)?;

        let resolver = TsConfigResolver::load_from_workspace(workspace_root).unwrap_or_default();
        let mut file_symbols_map: HashMap<String, Vec<SemanticNode>> = HashMap::new();
        let mut file_imports_map: HashMap<String, Vec<ExtractedImport>> = HashMap::new();

        // Pass 1: Parse all symbols and imports in every TS file
        for file in &all_ts_files {
            let raw_rel = file.strip_prefix(workspace_root).unwrap_or(file);
            let rel_path = TsConfigResolver::normalize_path(raw_rel)
                .to_string_lossy()
                .to_string();

            // A failed read must not masquerade as an empty file: report it and skip the file.
            let source_text = match fs::read_to_string(file) {
                Ok(text) => text,
                Err(e) => {
                    diagnostics.push(IndexDiagnostic {
                        file_path: rel_path.clone(),
                        message: format!("failed to read source file: {e}"),
                    });
                    continue;
                }
            };
            let analysis = match TsAstSlicer::analyze_file_detailed(file, &source_text) {
                Ok(analysis) => analysis,
                Err(e) => {
                    diagnostics.push(IndexDiagnostic {
                        file_path: rel_path.clone(),
                        message: format!("failed to analyze source file: {e}"),
                    });
                    continue;
                }
            };
            for parse_error in &analysis.parse_errors {
                diagnostics.push(IndexDiagnostic {
                    file_path: rel_path.clone(),
                    message: format!("partial parse: {parse_error}"),
                });
            }
            let symbols = analysis.symbols;
            let imports = TsAstSlicer::extract_imports(file, &source_text).unwrap_or_default();

            let mut node_list = Vec::new();
            for sym in symbols {
                let node = Self::upsert_ast_symbol(&mut graph, &rel_path, &sym);
                node_list.push(node);
            }
            file_symbols_map.insert(rel_path.clone(), node_list);
            file_imports_map.insert(rel_path, imports);
        }

        // Pass 2: Connect cross-file call and type references based on AST imports & path mappings
        for (rel_path, nodes) in &file_symbols_map {
            let file_path = workspace_root.join(rel_path);
            let source_text = fs::read_to_string(&file_path).unwrap_or_default();
            let imports = file_imports_map.get(rel_path);

            if let Some(import_list) = imports
                && !import_list.is_empty()
            {
                // Edge evidence comes from semantically resolved references to the
                // import bindings, never from textual name containment.
                let references = TsAstSlicer::extract_import_references(&file_path, &source_text)
                    .unwrap_or_default();

                for import_decl in import_list {
                    let resolved_target = resolver.resolve_module(
                        workspace_root,
                        Path::new(rel_path),
                        &import_decl.source,
                    );

                    let target_rel_str = match resolved_target {
                        Some(ref p) => p.to_string_lossy().to_string(),
                        None => continue,
                    };

                    let target_nodes = match file_symbols_map.get(&target_rel_str) {
                        Some(nodes) => nodes,
                        None => continue,
                    };

                    for specifier in &import_decl.specifiers {
                        // Only resolved references to this binding are evidence; an
                        // unused import produces no sites and therefore no edge.
                        let sites: Vec<&ImportReferenceSite> = references
                            .iter()
                            .filter(|site| site.local_name == specifier.local_name)
                            .collect();
                        if sites.is_empty() {
                            continue;
                        }

                        for target_node in target_nodes {
                            let is_match = if specifier.imported_name == "*"
                                || specifier.imported_name == "default"
                            {
                                target_node.is_exported
                            } else {
                                target_node.display_name == specifier.imported_name
                            };

                            if !is_match {
                                continue;
                            }

                            // Attribute each site to every declaration whose span
                            // contains it (a method reference is also a reference of
                            // its enclosing class); module-level sites fall back to
                            // the primary node. Keep the earliest site per caller.
                            let mut earliest_by_caller: std::collections::BTreeMap<
                                &str,
                                (usize, bool),
                            > = std::collections::BTreeMap::new();
                            for site in &sites {
                                if specifier.imported_name == "*"
                                    && site.member_name.as_deref()
                                        != Some(target_node.display_name.as_str())
                                {
                                    continue;
                                }

                                let mut attributed = false;
                                for caller in nodes.iter().filter(|n| {
                                    site.byte_offset >= n.byte_range.0
                                        && site.byte_offset < n.byte_range.1
                                }) {
                                    attributed = true;
                                    let entry = earliest_by_caller
                                        .entry(caller.symbol_id.as_str())
                                        .or_insert((site.line, site.is_type_reference));
                                    if site.line < entry.0 {
                                        *entry = (site.line, site.is_type_reference);
                                    }
                                }

                                if !attributed
                                    && let Some(primary) = nodes
                                        .iter()
                                        .find(|n| n.is_exported)
                                        .or_else(|| nodes.first())
                                {
                                    earliest_by_caller
                                        .entry(primary.symbol_id.as_str())
                                        .or_insert((site.line, site.is_type_reference));
                                }
                            }

                            for (caller_symbol, (site_line, is_type_ref)) in earliest_by_caller {
                                let kind = if specifier.is_type_only
                                    || is_type_ref
                                    || target_node.role == NodeRole::ContractDefinition
                                {
                                    EdgeKind::ReferencesType
                                } else if target_node.mutates_domain_state {
                                    EdgeKind::MutatesState
                                } else {
                                    EdgeKind::Calls
                                };

                                graph.add_edge_by_symbols(
                                    caller_symbol,
                                    &target_node.symbol_id,
                                    SemanticEdge {
                                        kind,
                                        call_site_line: site_line,
                                        is_dynamic_trace: false,
                                        confidence: EdgeConfidence::Extracted,
                                    },
                                );
                            }
                        }
                    }
                }
            } else {
                // Fallback for files without explicit imports (e.g. scripts or test fixtures)
                for node in nodes {
                    let slice = if node.byte_range.1 <= source_text.len()
                        && node.byte_range.0 < node.byte_range.1
                    {
                        &source_text[node.byte_range.0..node.byte_range.1]
                    } else {
                        &source_text
                    };

                    for (other_rel, other_nodes) in &file_symbols_map {
                        if other_rel == rel_path {
                            continue;
                        }
                        for target_node in other_nodes {
                            if target_node.is_exported && Self::slice_references(slice, target_node)
                            {
                                let kind = if target_node.role == NodeRole::ContractDefinition {
                                    EdgeKind::ReferencesType
                                } else if target_node.mutates_domain_state {
                                    EdgeKind::MutatesState
                                } else {
                                    EdgeKind::Calls
                                };

                                graph.add_edge_by_symbols(
                                    &node.symbol_id,
                                    &target_node.symbol_id,
                                    SemanticEdge {
                                        kind,
                                        call_site_line: node.line_range.0,
                                        is_dynamic_trace: false,
                                        confidence: EdgeConfidence::Inferred,
                                    },
                                );
                            }
                        }
                    }
                }
            }
        }

        // Pass 3: Connect same-file call and type dependencies from semantically
        // resolved references, which neither the import pass nor the cross-file
        // fallback above can discover.
        for (rel_path, nodes) in &file_symbols_map {
            let file_path = workspace_root.join(rel_path);
            let source_text = fs::read_to_string(&file_path).unwrap_or_default();
            let references = TsAstSlicer::extract_same_file_references(&file_path, &source_text)
                .unwrap_or_default();
            if references.is_empty() {
                continue;
            }

            // Repeated references collapse into one edge at the earliest site.
            let mut best: HashMap<(&str, &str, EdgeKind), usize> = HashMap::new();
            for reference in &references {
                let Some(target) = nodes
                    .iter()
                    .find(|n| n.display_name == reference.target_name)
                else {
                    continue;
                };
                // Attribute the reference to the innermost declaration containing it.
                let Some(caller) = nodes
                    .iter()
                    .filter(|n| {
                        reference.byte_offset >= n.byte_range.0
                            && reference.byte_offset < n.byte_range.1
                    })
                    .min_by_key(|n| n.byte_range.1 - n.byte_range.0)
                else {
                    continue;
                };
                if caller.symbol_id == target.symbol_id {
                    continue;
                }

                let kind = if reference.reference_use == ReferenceUse::Type
                    || target.role == NodeRole::ContractDefinition
                {
                    EdgeKind::ReferencesType
                } else if target.mutates_domain_state {
                    EdgeKind::MutatesState
                } else {
                    EdgeKind::Calls
                };

                let entry = best
                    .entry((&caller.symbol_id, &target.symbol_id, kind))
                    .or_insert(reference.line);
                *entry = (*entry).min(reference.line);
            }

            let mut edges: Vec<_> = best.into_iter().collect();
            edges.sort_by(|a, b| (a.0.0, a.0.1, a.1).cmp(&(b.0.0, b.0.1, b.1)));
            for ((from, to, kind), line) in edges {
                graph.add_edge_by_symbols(
                    from,
                    to,
                    SemanticEdge {
                        kind,
                        call_site_line: line,
                        is_dynamic_trace: false,
                        confidence: EdgeConfidence::Extracted,
                    },
                );
            }
        }

        Ok((graph, diagnostics))
    }

    /// Incrementally updates a single file in the CodebaseGraph after a file modification.
    /// Re-parses AST for only the affected file, updates/upserts nodes and their signature hashes.
    pub fn update_file_in_graph(
        graph: &mut CodebaseGraph,
        workspace_root: &Path,
        file_path: &Path,
    ) -> Result<Vec<String>> {
        let raw_rel = file_path.strip_prefix(workspace_root).unwrap_or(file_path);
        let rel_path = TsConfigResolver::normalize_path(raw_rel)
            .to_string_lossy()
            .to_string();

        let source_text = fs::read_to_string(file_path).unwrap_or_default();
        let symbols = TsAstSlicer::analyze_file(file_path, &source_text).unwrap_or_default();

        let new_symbol_ids: std::collections::HashSet<String> = symbols
            .iter()
            .map(|s| Self::symbol_id_for(&rel_path, s))
            .collect();

        // Prune any symbols that previously existed in this file but were deleted or renamed
        let old_file_symbols: Vec<String> = graph
            .symbol_to_index
            .iter()
            .filter(|&(sym, idx)| {
                graph.graph[*idx].file_path == rel_path && !new_symbol_ids.contains(sym)
            })
            .map(|(sym, _)| sym.clone())
            .collect();

        for old_sym in old_file_symbols {
            graph.remove_node_by_symbol(&old_sym);
        }

        let mut updated_symbols = Vec::new();
        for sym in symbols {
            let node = Self::upsert_ast_symbol(graph, &rel_path, &sym);
            updated_symbols.push(node.symbol_id);
        }

        Ok(updated_symbols)
    }

    /// Upserts an AST-extracted symbol while preserving `ContractDefinition` identity
    /// when a type and value share the same TypeScript symbol name (declaration merging).
    fn upsert_ast_symbol(
        graph: &mut CodebaseGraph,
        rel_path: &str,
        sym: &crate::ast_slicer::ExtractedTsSymbol,
    ) -> SemanticNode {
        let symbol_id = Self::symbol_id_for(rel_path, sym);
        let role = Self::classify_role(rel_path, &sym.name, sym.is_contract, sym.mutates_state);

        if let Some(&idx) = graph.symbol_to_index.get(&symbol_id)
            && graph.graph[idx].role == NodeRole::ContractDefinition
            && role != NodeRole::ContractDefinition
        {
            let existing = &mut graph.graph[idx];
            existing.mutates_domain_state |= sym.mutates_state;
            existing.is_exported |= sym.is_exported;
            return existing.clone();
        }

        let node = SemanticNode {
            symbol_id,
            display_name: sym.name.clone(),
            file_path: rel_path.to_string(),
            byte_range: sym.byte_range,
            line_range: sym.line_range,
            role,
            signature_hash: sym.signature_hash.clone(),
            mutates_domain_state: sym.mutates_state,
            is_exported: sym.is_exported,
        };
        graph.upsert_node(node.clone());
        node
    }

    pub fn collect_ts_files(dir: &Path, files: &mut Vec<std::path::PathBuf>) -> Result<()> {
        if !dir.is_dir() {
            return Ok(());
        }
        let read_dir = match fs::read_dir(dir) {
            Ok(rd) => rd,
            Err(_) => return Ok(()),
        };
        for entry in read_dir {
            let entry = match entry {
                Ok(e) => e,
                Err(_) => continue,
            };
            let path = entry.path();
            if path.is_dir() {
                let name = path.file_name().unwrap_or_default().to_string_lossy();
                if !name.starts_with('.')
                    && name != "node_modules"
                    && name != "dist"
                    && name != "target"
                    && name != "do-not-care"
                {
                    let _ = Self::collect_ts_files(&path, files);
                }
            } else if let Some(ext) = path.extension()
                && (ext == "ts" || ext == "tsx")
            {
                files.push(path);
            }
        }
        Ok(())
    }

    pub fn classify_role(
        rel_path: &str,
        symbol: &str,
        is_contract: bool,
        mutates_state: bool,
    ) -> NodeRole {
        if is_contract || rel_path.ends_with(".types.ts") || rel_path.ends_with(".dto.ts") {
            NodeRole::ContractDefinition
        } else if rel_path.contains(".controller.")
            || rel_path.contains("/routes/")
            || symbol.contains("Controller")
            || symbol.contains("Handler")
        {
            NodeRole::EntryGate
        } else if rel_path.contains(".repository.") || rel_path.contains(".dao.") || mutates_state {
            NodeRole::DataRepository
        } else if rel_path.contains("/utils/")
            || rel_path.contains("/logger/")
            || rel_path.contains("/helpers/")
        {
            NodeRole::UtilityNoise
        } else {
            NodeRole::BusinessLogic
        }
    }

    pub fn short_display_name(scip_symbol: &str) -> String {
        scip_symbol
            .split('/')
            .next_back()
            .unwrap_or(scip_symbol)
            .to_string()
    }
}
