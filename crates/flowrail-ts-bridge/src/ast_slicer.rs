use anyhow::{Result, anyhow};
use flowrail_core::contract::{ContractHasher, ContractKind, ExportedSymbolContract};
use oxc_allocator::Allocator;
use oxc_ast::AstKind;
use oxc_ast::ast::{
    Class, Declaration, ExportDefaultDeclaration, ExportDefaultDeclarationKind,
    ImportDeclarationSpecifier, ImportOrExportKind, MemberExpression, Statement,
};
use oxc_parser::Parser;
use oxc_semantic::SemanticBuilder;
use oxc_span::{GetSpan, SourceType, Span};
use std::collections::HashSet;
use std::path::Path;

#[derive(Debug, Clone)]
pub struct ExtractedTsSymbol {
    pub name: String,
    pub byte_range: (usize, usize),
    pub line_range: (usize, usize),
    pub is_exported: bool,
    pub is_default_export: bool,
    // Static and instance methods can share a name, so identity needs the dispatch kind.
    pub is_static: bool,
    pub is_contract: bool,
    pub mutates_state: bool,
    pub signature_hash: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExtractedImport {
    pub source: String,
    pub specifiers: Vec<ImportSpecifierDetail>,
    pub is_type_only: bool,
    pub line: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImportSpecifierDetail {
    pub imported_name: String,
    pub local_name: String,
    pub is_type_only: bool,
}

/// One identifier occurrence that semantic analysis resolved to an import binding.
/// Textual mentions (import declarations, comments, string literals) never appear
/// here, and references to a shadowing local binding resolve to that local instead.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImportReferenceSite {
    pub local_name: String,
    pub byte_offset: usize,
    pub line: usize,
    pub is_type_reference: bool,
    /// `Some(name)` when the binding is the object of a static member access
    /// (`ns.name`), which is how namespace imports reach their target symbol.
    pub member_name: Option<String>,
}

/// Result of analyzing one source file: the extracted symbols plus any parser
/// diagnostics, so a recoverable partial parse is distinguishable from a clean one.
#[derive(Debug, Clone, Default)]
pub struct FileAnalysis {
    pub symbols: Vec<ExtractedTsSymbol>,
    pub parse_errors: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReferenceUse {
    Call,
    Type,
    Value,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExtractedReference {
    pub target_name: String,
    pub byte_offset: usize,
    pub line: usize,
    pub reference_use: ReferenceUse,
}

pub struct TsAstSlicer;

impl TsAstSlicer {
    /// Parses a TypeScript file using oxc and extracts all top-level exported/internal declarations
    /// along with their exact byte ranges and contract hashes.
    pub fn analyze_file(file_path: &Path, source_text: &str) -> Result<Vec<ExtractedTsSymbol>> {
        Ok(Self::analyze_file_detailed(file_path, source_text)?.symbols)
    }

    /// Like `analyze_file`, but also returns the parser diagnostics: a malformed file
    /// yields its recoverable symbols alongside the errors instead of looking complete.
    pub fn analyze_file_detailed(file_path: &Path, source_text: &str) -> Result<FileAnalysis> {
        let allocator = Allocator::default();
        let source_type = SourceType::from_path(file_path)
            .unwrap_or_default()
            .with_typescript(true);
        let ret = Parser::new(&allocator, source_text, source_type).parse();

        let line_starts = Self::compute_line_starts(source_text);
        let mut symbols = Vec::new();
        let mut default_export_locals: Vec<String> = Vec::new();

        for stmt in &ret.program.body {
            match stmt {
                Statement::ExportNamedDeclaration(export_decl) => {
                    if let Some(decl) = &export_decl.declaration {
                        symbols.extend(Self::extract_declarations(
                            decl,
                            export_decl.span,
                            true,
                            source_text,
                            &line_starts,
                        ));
                    } else if export_decl.source.is_none() {
                        // `export { x as default }` binds the module default to local x
                        for spec in &export_decl.specifiers {
                            if spec.exported.name() == "default" {
                                default_export_locals.push(spec.local.name().to_string());
                            }
                        }
                    }
                }
                Statement::ExportDefaultDeclaration(default_decl) => {
                    symbols.extend(Self::extract_default_export(
                        default_decl,
                        source_text,
                        &line_starts,
                        &mut default_export_locals,
                    ));
                }
                _ => {
                    if let Some(decl) = stmt.as_declaration() {
                        symbols.extend(Self::extract_declarations(
                            decl,
                            stmt.span(),
                            false,
                            source_text,
                            &line_starts,
                        ));
                    }
                }
            }
        }

        // `export default <identifier>` marks an existing declaration as the default export
        for local in &default_export_locals {
            if let Some(sym) = symbols.iter_mut().find(|s| &s.name == local) {
                sym.is_exported = true;
                sym.is_default_export = true;
            }
        }

        Ok(FileAnalysis {
            symbols,
            parse_errors: ret.errors.iter().map(|e| e.to_string()).collect(),
        })
    }

    fn extract_default_export(
        default_decl: &ExportDefaultDeclaration,
        source_text: &str,
        line_starts: &[usize],
        default_export_locals: &mut Vec<String>,
    ) -> Vec<ExtractedTsSymbol> {
        let start = default_decl.span.start as usize;
        let end = default_decl.span.end as usize;
        let slice = &source_text[start..end.min(source_text.len())];
        let line_range = (
            Self::byte_to_line(line_starts, start),
            Self::byte_to_line(line_starts, end),
        );
        let signature_hash = blake3::hash(slice.as_bytes()).to_hex().to_string();

        match &default_decl.declaration {
            ExportDefaultDeclarationKind::FunctionDeclaration(func) => {
                // Anonymous default functions are addressable only as `default`
                let name = func
                    .id
                    .as_ref()
                    .map(|id| id.name.to_string())
                    .unwrap_or_else(|| "default".to_string());
                vec![ExtractedTsSymbol {
                    name,
                    byte_range: (start, end),
                    line_range,
                    is_exported: true,
                    is_default_export: true,
                    is_static: false,
                    is_contract: false,
                    mutates_state: Self::slice_mutates_state(slice),
                    signature_hash,
                }]
            }
            ExportDefaultDeclarationKind::ClassDeclaration(cls) => Self::extract_class_symbols(
                cls,
                default_decl.span,
                true,
                true,
                source_text,
                line_starts,
            ),
            ExportDefaultDeclarationKind::TSInterfaceDeclaration(iface) => {
                vec![ExtractedTsSymbol {
                    name: iface.id.name.to_string(),
                    byte_range: (start, end),
                    line_range,
                    is_exported: true,
                    is_default_export: true,
                    is_static: false,
                    is_contract: true,
                    mutates_state: false,
                    signature_hash,
                }]
            }
            ExportDefaultDeclarationKind::Identifier(ident) => {
                default_export_locals.push(ident.name.to_string());
                Vec::new()
            }
            _ => Vec::new(),
        }
    }

    fn extract_class_symbols(
        cls: &Class,
        outer_span: Span,
        is_exported: bool,
        is_default_export: bool,
        source_text: &str,
        line_starts: &[usize],
    ) -> Vec<ExtractedTsSymbol> {
        let start = outer_span.start as usize;
        let end = outer_span.end as usize;
        let slice = &source_text[start..end.min(source_text.len())];
        let line_range = (
            Self::byte_to_line(line_starts, start),
            Self::byte_to_line(line_starts, end),
        );

        // Anonymous classes are only reachable as the default export
        let class_name = match &cls.id {
            Some(id) => id.name.to_string(),
            None if is_default_export => "default".to_string(),
            None => return Vec::new(),
        };

        let mut out = vec![ExtractedTsSymbol {
            name: class_name.clone(),
            byte_range: (start, end),
            line_range,
            is_exported,
            is_default_export,
            is_static: false,
            is_contract: false,
            mutates_state: Self::slice_mutates_state(slice),
            signature_hash: blake3::hash(slice.as_bytes()).to_hex().to_string(),
        }];

        for elem in &cls.body.body {
            if let oxc_ast::ast::ClassElement::MethodDefinition(method) = elem
                && let Some(method_name) = method.key.static_name()
            {
                let m_start = method.span.start as usize;
                let m_end = method.span.end as usize;
                let m_slice = &source_text[m_start..m_end.min(source_text.len())];
                let m_line_range = (
                    Self::byte_to_line(line_starts, m_start),
                    Self::byte_to_line(line_starts, m_end),
                );
                out.push(ExtractedTsSymbol {
                    name: format!("{}.{}", class_name, method_name),
                    byte_range: (m_start, m_end),
                    line_range: m_line_range,
                    is_exported,
                    is_default_export: false,
                    is_static: method.r#static,
                    is_contract: false,
                    mutates_state: Self::slice_mutates_state(m_slice),
                    signature_hash: blake3::hash(m_slice.as_bytes()).to_hex().to_string(),
                });
            }
        }
        out
    }

    /// Extracts all exported contracts from a TypeScript file for before/after mutation comparison.
    pub fn extract_exported_contracts(
        file_path: &Path,
        source_text: &str,
    ) -> Result<Vec<ExportedSymbolContract>> {
        let allocator = Allocator::default();
        let source_type = SourceType::from_path(file_path)
            .unwrap_or_default()
            .with_typescript(true);
        let ret = Parser::new(&allocator, source_text, source_type).parse();

        if !ret.errors.is_empty() {
            let err_msgs: Vec<String> = ret.errors.iter().map(|e| e.to_string()).collect();
            return Err(anyhow!(
                "Syntax error during AST parse: {}",
                err_msgs.join("; ")
            ));
        }

        // Names with body-less overload declarations expose only those
        // declarations; their implementation signature is not callable.
        let mut overloaded: HashSet<&str> = HashSet::new();
        for stmt in &ret.program.body {
            if let Statement::ExportNamedDeclaration(export_decl) = stmt
                && let Some(Declaration::FunctionDeclaration(func)) = &export_decl.declaration
                && func.body.is_none()
                && let Some(id) = &func.id
            {
                overloaded.insert(id.name.as_str());
            }
        }

        let mut contracts = Vec::new();
        for stmt in &ret.program.body {
            collect_statement_contracts(stmt, source_text, &mut contracts, &overloaded);
        }

        Ok(contracts)
    }

    /// Resolves references to top-level declarations of the same file via oxc semantic
    /// analysis, so intra-file dependencies need no name-substring heuristics: shadowed
    /// identifiers resolve to their local binding and string mentions are not references.
    pub fn extract_same_file_references(
        file_path: &Path,
        source_text: &str,
    ) -> Result<Vec<ExtractedReference>> {
        let allocator = Allocator::default();
        let source_type = SourceType::from_path(file_path)
            .unwrap_or_default()
            .with_typescript(true);
        let ret = Parser::new(&allocator, source_text, source_type).parse();
        let semantic = SemanticBuilder::new().build(&ret.program).semantic;

        let line_starts = Self::compute_line_starts(source_text);
        let symbols = semantic.symbols();
        let scopes = semantic.scopes();
        let nodes = semantic.nodes();

        let mut references = Vec::new();
        for symbol_id in scopes.iter_bindings_in(scopes.root_scope_id()) {
            // Import bindings resolve to other files; only same-file declarations count here.
            let declaration_kind = nodes.kind(symbols.get_declaration(symbol_id));
            if matches!(
                declaration_kind,
                AstKind::ImportSpecifier(_)
                    | AstKind::ImportDefaultSpecifier(_)
                    | AstKind::ImportNamespaceSpecifier(_)
            ) {
                continue;
            }

            let target_name = symbols.get_name(symbol_id).to_string();
            for reference in symbols.get_resolved_references(symbol_id) {
                let byte_offset = nodes.get_node(reference.node_id()).span().start as usize;
                let reference_use = match nodes
                    .parent_id(reference.node_id())
                    .map(|parent_id| nodes.kind(parent_id))
                {
                    Some(AstKind::CallExpression(_)) | Some(AstKind::NewExpression(_)) => {
                        ReferenceUse::Call
                    }
                    Some(AstKind::TSTypeReference(_)) => ReferenceUse::Type,
                    _ => ReferenceUse::Value,
                };
                references.push(ExtractedReference {
                    target_name: target_name.clone(),
                    byte_offset,
                    line: Self::byte_to_line(&line_starts, byte_offset),
                    reference_use,
                });
            }
        }

        Ok(references)
    }

    pub fn compute_file_contract_hash(file_path: &Path, source_text: &str) -> Result<String> {
        let contracts = Self::extract_exported_contracts(file_path, source_text)?;
        Ok(ContractHasher::hash_normalized_surface(&contracts))
    }

    pub fn slice_lines(source_text: &str, start_line: usize, end_line: usize) -> String {
        let lines: Vec<&str> = source_text.lines().collect();
        if lines.is_empty() {
            return String::new();
        }
        let s = start_line
            .saturating_sub(1)
            .min(lines.len().saturating_sub(1));
        let e = end_line.min(lines.len());
        lines[s..e]
            .iter()
            .enumerate()
            .map(|(idx, line)| format!("{:4} | {}", s + idx + 1, line))
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// Extracts all import declarations (and re-export sources) from a TypeScript file using oxc.
    pub fn extract_imports(file_path: &Path, source_text: &str) -> Result<Vec<ExtractedImport>> {
        let allocator = Allocator::default();
        let source_type = SourceType::from_path(file_path)
            .unwrap_or_default()
            .with_typescript(true);
        let ret = Parser::new(&allocator, source_text, source_type).parse();
        let line_starts = Self::compute_line_starts(source_text);
        let mut imports = Vec::new();

        for stmt in &ret.program.body {
            match stmt {
                Statement::ImportDeclaration(import_decl) => {
                    let source = import_decl.source.value.to_string();
                    let line = Self::byte_to_line(&line_starts, import_decl.span.start as usize);
                    let is_type_only = import_decl.import_kind == ImportOrExportKind::Type;
                    let mut specifiers = Vec::new();

                    if let Some(specs) = &import_decl.specifiers {
                        for spec in specs {
                            match spec {
                                ImportDeclarationSpecifier::ImportSpecifier(s) => {
                                    let imported_name = s.imported.name().to_string();
                                    let local_name = s.local.name.to_string();
                                    let spec_type_only =
                                        is_type_only || s.import_kind == ImportOrExportKind::Type;
                                    specifiers.push(ImportSpecifierDetail {
                                        imported_name,
                                        local_name,
                                        is_type_only: spec_type_only,
                                    });
                                }
                                ImportDeclarationSpecifier::ImportDefaultSpecifier(s) => {
                                    specifiers.push(ImportSpecifierDetail {
                                        imported_name: "default".to_string(),
                                        local_name: s.local.name.to_string(),
                                        is_type_only,
                                    });
                                }
                                ImportDeclarationSpecifier::ImportNamespaceSpecifier(s) => {
                                    specifiers.push(ImportSpecifierDetail {
                                        imported_name: "*".to_string(),
                                        local_name: s.local.name.to_string(),
                                        is_type_only,
                                    });
                                }
                            }
                        }
                    }

                    imports.push(ExtractedImport {
                        source,
                        specifiers,
                        is_type_only,
                        line,
                    });
                }
                Statement::ExportNamedDeclaration(export_decl) => {
                    if let Some(src) = &export_decl.source {
                        let source = src.value.to_string();
                        let line =
                            Self::byte_to_line(&line_starts, export_decl.span.start as usize);
                        let is_type_only = export_decl.export_kind == ImportOrExportKind::Type;
                        let mut specifiers = Vec::new();

                        for spec in &export_decl.specifiers {
                            let imported_name = spec.local.name().to_string();
                            let local_name = spec.exported.name().to_string();
                            let spec_type_only =
                                is_type_only || spec.export_kind == ImportOrExportKind::Type;
                            specifiers.push(ImportSpecifierDetail {
                                imported_name,
                                local_name,
                                is_type_only: spec_type_only,
                            });
                        }

                        imports.push(ExtractedImport {
                            source,
                            specifiers,
                            is_type_only,
                            line,
                        });
                    }
                }
                Statement::ExportAllDeclaration(export_all) => {
                    let source = export_all.source.value.to_string();
                    let line = Self::byte_to_line(&line_starts, export_all.span.start as usize);
                    let is_type_only = export_all.export_kind == ImportOrExportKind::Type;
                    imports.push(ExtractedImport {
                        source,
                        specifiers: vec![ImportSpecifierDetail {
                            imported_name: "*".to_string(),
                            local_name: "*".to_string(),
                            is_type_only,
                        }],
                        is_type_only,
                        line,
                    });
                }
                _ => {}
            }
        }

        Ok(imports)
    }

    /// Resolves the actual identifier references to every import binding in a file
    /// via oxc semantic analysis, replacing textual name containment as edge evidence.
    pub fn extract_import_references(
        file_path: &Path,
        source_text: &str,
    ) -> Result<Vec<ImportReferenceSite>> {
        let allocator = Allocator::default();
        let source_type = SourceType::from_path(file_path)
            .unwrap_or_default()
            .with_typescript(true);
        let ret = Parser::new(&allocator, source_text, source_type).parse();
        let semantic = SemanticBuilder::new().build(&ret.program).semantic;
        let line_starts = Self::compute_line_starts(source_text);

        let mut sites = Vec::new();
        for symbol_id in semantic.symbols().symbol_ids() {
            let is_import_binding = matches!(
                semantic.symbol_declaration(symbol_id).kind(),
                AstKind::ImportSpecifier(_)
                    | AstKind::ImportDefaultSpecifier(_)
                    | AstKind::ImportNamespaceSpecifier(_)
            );
            if !is_import_binding {
                continue;
            }

            let local_name = semantic.symbols().get_name(symbol_id).to_string();
            for reference in semantic.symbol_references(symbol_id) {
                let span = semantic.reference_span(reference);
                let byte_offset = span.start as usize;

                let member_name = match semantic.nodes().parent_node(reference.node_id()) {
                    Some(parent) => match parent.kind() {
                        AstKind::MemberExpression(MemberExpression::StaticMemberExpression(
                            member,
                        )) if member.object.span() == span => {
                            Some(member.property.name.to_string())
                        }
                        _ => None,
                    },
                    None => None,
                };

                sites.push(ImportReferenceSite {
                    local_name: local_name.clone(),
                    byte_offset,
                    line: Self::byte_to_line(&line_starts, byte_offset),
                    is_type_reference: reference.is_type(),
                    member_name,
                });
            }
        }

        Ok(sites)
    }

    fn extract_declarations(
        decl: &Declaration,
        outer_span: Span,
        is_exported: bool,
        source_text: &str,
        line_starts: &[usize],
    ) -> Vec<ExtractedTsSymbol> {
        let start = outer_span.start as usize;
        let end = outer_span.end as usize;
        let slice = &source_text[start..end.min(source_text.len())];
        let line_range = (
            Self::byte_to_line(line_starts, start),
            Self::byte_to_line(line_starts, end),
        );

        let mutates_state = Self::slice_mutates_state(slice);

        match decl {
            Declaration::TSInterfaceDeclaration(iface) => vec![ExtractedTsSymbol {
                name: iface.id.name.to_string(),
                byte_range: (start, end),
                line_range,
                is_exported,
                is_default_export: false,
                is_static: false,
                is_contract: true,
                mutates_state: false,
                signature_hash: blake3::hash(slice.as_bytes()).to_hex().to_string(),
            }],
            Declaration::TSTypeAliasDeclaration(alias) => vec![ExtractedTsSymbol {
                name: alias.id.name.to_string(),
                byte_range: (start, end),
                line_range,
                is_exported,
                is_default_export: false,
                is_static: false,
                is_contract: true,
                mutates_state: false,
                signature_hash: blake3::hash(slice.as_bytes()).to_hex().to_string(),
            }],
            Declaration::FunctionDeclaration(func) => {
                let Some(id) = func.id.as_ref() else {
                    return Vec::new();
                };
                vec![ExtractedTsSymbol {
                    name: id.name.to_string(),
                    byte_range: (start, end),
                    line_range,
                    is_exported,
                    is_default_export: false,
                    is_static: false,
                    is_contract: false,
                    mutates_state,
                    signature_hash: blake3::hash(slice.as_bytes()).to_hex().to_string(),
                }]
            }
            Declaration::ClassDeclaration(cls) => Self::extract_class_symbols(
                cls,
                outer_span,
                is_exported,
                false,
                source_text,
                line_starts,
            ),
            Declaration::VariableDeclaration(var_decl) => var_decl
                .declarations
                .iter()
                .filter_map(|declarator| {
                    // Only named bindings get a node; destructuring has no single identity.
                    let oxc_ast::ast::BindingPatternKind::BindingIdentifier(ident) =
                        &declarator.id.kind
                    else {
                        return None;
                    };
                    let d_start = declarator.span.start as usize;
                    let d_end = declarator.span.end as usize;
                    let d_slice = &source_text[d_start..d_end.min(source_text.len())];
                    Some(ExtractedTsSymbol {
                        name: ident.name.to_string(),
                        is_default_export: false,
                        is_static: false,
                        byte_range: (d_start, d_end),
                        line_range: (
                            Self::byte_to_line(line_starts, d_start),
                            Self::byte_to_line(line_starts, d_end),
                        ),
                        is_exported,
                        is_contract: false,
                        mutates_state: Self::slice_mutates_state(d_slice),
                        signature_hash: blake3::hash(d_slice.as_bytes()).to_hex().to_string(),
                    })
                })
                .collect(),
            _ => Vec::new(),
        }
    }

    fn slice_mutates_state(slice: &str) -> bool {
        slice.contains(".save(")
            || slice.contains(".insert(")
            || slice.contains(".update(")
            || slice.contains(".delete(")
            || slice.contains("prisma.")
            || slice.contains(" dispatch(")
    }

    fn compute_line_starts(source: &str) -> Vec<usize> {
        let mut starts = vec![0];
        for (i, b) in source.bytes().enumerate() {
            if b == b'\n' {
                starts.push(i + 1);
            }
        }
        starts
    }

    fn byte_to_line(line_starts: &[usize], byte_offset: usize) -> usize {
        match line_starts.binary_search(&byte_offset) {
            Ok(idx) => idx + 1,
            Err(idx) => idx,
        }
    }
}

fn collect_statement_contracts(
    stmt: &Statement,
    source_text: &str,
    contracts: &mut Vec<ExportedSymbolContract>,
    overloaded: &HashSet<&str>,
) {
    match stmt {
        Statement::ExportNamedDeclaration(export_decl) => {
            let Some(decl) = &export_decl.declaration else {
                return;
            };
            match decl {
                Declaration::TSInterfaceDeclaration(iface) => {
                    contracts.push(extract_interface_contract(iface, source_text));
                }
                Declaration::TSTypeAliasDeclaration(alias) => {
                    contracts.push(extract_type_alias_contract(alias, source_text));
                }
                Declaration::FunctionDeclaration(func) => {
                    let is_overload_impl = func.body.is_some()
                        && func
                            .id
                            .as_ref()
                            .is_some_and(|id| overloaded.contains(id.name.as_str()));
                    if !is_overload_impl {
                        contracts.extend(extract_function_contract(func, source_text));
                    }
                }
                Declaration::ClassDeclaration(cls) => {
                    contracts.extend(extract_class_contract(cls, source_text));
                }
                Declaration::VariableDeclaration(var_decl) => {
                    extract_variable_contracts(var_decl, source_text, contracts);
                }
                _ => {}
            }
        }
        Statement::ExportDefaultDeclaration(export_decl) => {
            collect_default_export_contract(&export_decl.declaration, source_text, contracts);
        }
        _ => {}
    }
}

// A default export's public identity is the `default` binding, not its local name.
const DEFAULT_EXPORT_NAME: &str = "default";

fn collect_default_export_contract(
    kind: &oxc_ast::ast::ExportDefaultDeclarationKind,
    source_text: &str,
    contracts: &mut Vec<ExportedSymbolContract>,
) {
    use oxc_ast::ast::ExportDefaultDeclarationKind as Kind;
    match kind {
        Kind::FunctionDeclaration(func) => {
            contracts.extend(extract_default_function_contract(func, source_text));
        }
        Kind::ClassDeclaration(cls) => {
            contracts.push(extract_default_class_contract(cls, source_text));
        }
        Kind::TSInterfaceDeclaration(iface) => {
            contracts.push(extract_default_interface_contract(iface, source_text));
        }
        expr => {
            // `export default <expression>;` — the expression text is the exported surface.
            let span = expr.span();
            let raw_slice = &source_text[span.start as usize..span.end as usize];
            contracts.push(ExportedSymbolContract {
                symbol_name: DEFAULT_EXPORT_NAME.to_string(),
                kind: ContractKind::FunctionSignature,
                normalized_signature: raw_slice.trim().to_string(),
                signature_hash: blake3::hash(raw_slice.as_bytes()).to_hex().to_string(),
                inferred_return_evidence: None,
            });
        }
    }
}

/// Splices the exported identity over the declaration's local name inside `range`,
/// so renaming a local default-exported declaration keeps its contract stable.
fn replace_local_name(source_text: &str, range: (usize, usize), name_span: Option<Span>) -> String {
    let Some(name_span) = name_span else {
        return source_text[range.0..range.1].to_string();
    };
    let mut out = String::with_capacity(range.1 - range.0);
    out.push_str(&source_text[range.0..name_span.start as usize]);
    out.push_str(DEFAULT_EXPORT_NAME);
    out.push_str(&source_text[name_span.end as usize..range.1]);
    out
}

fn extract_default_function_contract(
    func: &oxc_ast::ast::Function,
    source_text: &str,
) -> Option<ExportedSymbolContract> {
    let body_start = func
        .body
        .as_ref()
        .map_or(func.span.end as usize, |b| b.span.start as usize);
    let header = replace_local_name(
        source_text,
        (func.span.start as usize, body_start),
        func.id.as_ref().map(|id| id.span),
    );
    let hash = blake3::hash(header.as_bytes()).to_hex().to_string();
    let inferred_return_evidence = if func.return_type.is_none() {
        Some(inferred_return_fingerprint(func, source_text))
    } else {
        None
    };
    Some(ExportedSymbolContract {
        symbol_name: DEFAULT_EXPORT_NAME.to_string(),
        kind: ContractKind::FunctionSignature,
        normalized_signature: header,
        signature_hash: hash,
        inferred_return_evidence,
    })
}

fn extract_default_class_contract(
    cls: &oxc_ast::ast::Class,
    source_text: &str,
) -> ExportedSymbolContract {
    let header = replace_local_name(
        source_text,
        (cls.span.start as usize, cls.body.span.start as usize),
        cls.id.as_ref().map(|id| id.span),
    );
    let class_surface = format_class_public_surface(cls, &header, source_text);
    let hash = blake3::hash(class_surface.as_bytes()).to_hex().to_string();
    ExportedSymbolContract {
        symbol_name: DEFAULT_EXPORT_NAME.to_string(),
        kind: ContractKind::ClassPublicSurface,
        normalized_signature: class_surface,
        signature_hash: hash,
        inferred_return_evidence: None,
    }
}

fn extract_default_interface_contract(
    iface: &oxc_ast::ast::TSInterfaceDeclaration,
    source_text: &str,
) -> ExportedSymbolContract {
    let surface = replace_local_name(
        source_text,
        (iface.span.start as usize, iface.span.end as usize),
        Some(iface.id.span),
    );
    let hash = blake3::hash(surface.as_bytes()).to_hex().to_string();
    ExportedSymbolContract {
        symbol_name: DEFAULT_EXPORT_NAME.to_string(),
        kind: ContractKind::Interface,
        normalized_signature: surface,
        signature_hash: hash,
        inferred_return_evidence: None,
    }
}

fn extract_interface_contract(
    iface: &oxc_ast::ast::TSInterfaceDeclaration,
    source_text: &str,
) -> ExportedSymbolContract {
    let name = iface.id.name.to_string();
    let raw_slice = &source_text[iface.span.start as usize..iface.span.end as usize];
    let hash = blake3::hash(raw_slice.as_bytes()).to_hex().to_string();
    ExportedSymbolContract {
        symbol_name: name,
        kind: ContractKind::Interface,
        normalized_signature: raw_slice.to_string(),
        signature_hash: hash,
        inferred_return_evidence: None,
    }
}

fn extract_type_alias_contract(
    alias: &oxc_ast::ast::TSTypeAliasDeclaration,
    source_text: &str,
) -> ExportedSymbolContract {
    let name = alias.id.name.to_string();
    let raw_slice = &source_text[alias.span.start as usize..alias.span.end as usize];
    let hash = blake3::hash(raw_slice.as_bytes()).to_hex().to_string();
    ExportedSymbolContract {
        symbol_name: name,
        kind: ContractKind::TypeAlias,
        normalized_signature: raw_slice.to_string(),
        signature_hash: hash,
        inferred_return_evidence: None,
    }
}

fn extract_function_contract(
    func: &oxc_ast::ast::Function,
    source_text: &str,
) -> Option<ExportedSymbolContract> {
    let id = func.id.as_ref()?;
    let name = id.name.to_string();
    let body_start = func
        .body
        .as_ref()
        .map_or(func.span.end as usize, |b| b.span.start as usize);
    let header_slice = &source_text[func.span.start as usize..body_start];
    let hash = blake3::hash(header_slice.as_bytes()).to_hex().to_string();
    // Without a return annotation the type is inferred from the body, so the contract carries a fingerprint of the return evidence instead of pretending the header is complete.
    let inferred_return_evidence = if func.return_type.is_none() {
        Some(inferred_return_fingerprint(func, source_text))
    } else {
        None
    };
    Some(ExportedSymbolContract {
        symbol_name: name,
        kind: ContractKind::FunctionSignature,
        normalized_signature: header_slice.to_string(),
        signature_hash: hash,
        inferred_return_evidence,
    })
}

/// BLAKE3 fingerprint over the normalized source of every return expression in the
/// function's own body. Returns of nested functions belong to those functions and
/// are excluded, so unrelated internal edits keep the fingerprint stable.
fn inferred_return_fingerprint(func: &oxc_ast::ast::Function, source_text: &str) -> String {
    let mut returns = Vec::new();
    if let Some(body) = &func.body {
        for stmt in &body.statements {
            collect_return_expressions(stmt, source_text, &mut returns);
        }
    }
    let canonical = returns
        .iter()
        .map(|expr| ContractHasher::normalize_signature_tokens(expr))
        .collect::<Vec<_>>()
        .join(";");
    blake3::hash(canonical.as_bytes()).to_hex().to_string()
}

fn collect_return_expressions(stmt: &Statement, source_text: &str, returns: &mut Vec<String>) {
    match stmt {
        Statement::ReturnStatement(ret) => {
            let expr = ret.argument.as_ref().map_or_else(String::new, |arg| {
                let span = arg.span();
                source_text[span.start as usize..span.end as usize].to_string()
            });
            returns.push(expr);
        }
        Statement::BlockStatement(block) => {
            for inner in &block.body {
                collect_return_expressions(inner, source_text, returns);
            }
        }
        Statement::IfStatement(if_stmt) => {
            collect_return_expressions(&if_stmt.consequent, source_text, returns);
            if let Some(alternate) = &if_stmt.alternate {
                collect_return_expressions(alternate, source_text, returns);
            }
        }
        Statement::ForStatement(for_stmt) => {
            collect_return_expressions(&for_stmt.body, source_text, returns);
        }
        Statement::ForInStatement(for_in) => {
            collect_return_expressions(&for_in.body, source_text, returns);
        }
        Statement::ForOfStatement(for_of) => {
            collect_return_expressions(&for_of.body, source_text, returns);
        }
        Statement::WhileStatement(while_stmt) => {
            collect_return_expressions(&while_stmt.body, source_text, returns);
        }
        Statement::DoWhileStatement(do_while) => {
            collect_return_expressions(&do_while.body, source_text, returns);
        }
        Statement::LabeledStatement(labeled) => {
            collect_return_expressions(&labeled.body, source_text, returns);
        }
        Statement::WithStatement(with_stmt) => {
            collect_return_expressions(&with_stmt.body, source_text, returns);
        }
        Statement::SwitchStatement(switch) => {
            for case in &switch.cases {
                for inner in &case.consequent {
                    collect_return_expressions(inner, source_text, returns);
                }
            }
        }
        Statement::TryStatement(try_stmt) => {
            for inner in &try_stmt.block.body {
                collect_return_expressions(inner, source_text, returns);
            }
            if let Some(handler) = &try_stmt.handler {
                for inner in &handler.body.body {
                    collect_return_expressions(inner, source_text, returns);
                }
            }
            if let Some(finalizer) = &try_stmt.finalizer {
                for inner in &finalizer.body {
                    collect_return_expressions(inner, source_text, returns);
                }
            }
        }
        _ => {}
    }
}

fn extract_variable_contracts(
    var_decl: &oxc_ast::ast::VariableDeclaration,
    source_text: &str,
    contracts: &mut Vec<ExportedSymbolContract>,
) {
    for declarator in &var_decl.declarations {
        let oxc_ast::ast::BindingPatternKind::BindingIdentifier(ident) = &declarator.id.kind else {
            continue;
        };
        let name = ident.name.to_string();
        let raw_slice = &source_text[declarator.span.start as usize..declarator.span.end as usize];
        let hash = blake3::hash(raw_slice.as_bytes()).to_hex().to_string();
        contracts.push(ExportedSymbolContract {
            symbol_name: name,
            kind: ContractKind::FunctionSignature,
            normalized_signature: raw_slice.to_string(),
            signature_hash: hash,
            inferred_return_evidence: None,
        });
    }
}

fn extract_class_contract(
    cls: &oxc_ast::ast::Class,
    source_text: &str,
) -> Option<ExportedSymbolContract> {
    let id = cls.id.as_ref()?;
    let name = id.name.to_string();
    let raw_slice = &source_text[cls.span.start as usize..cls.span.end as usize];
    let hash = blake3::hash(raw_slice.as_bytes()).to_hex().to_string();
    let class_surface = extract_class_public_surface(cls, source_text);

    Some(ExportedSymbolContract {
        symbol_name: name,
        kind: ContractKind::ClassPublicSurface,
        normalized_signature: class_surface,
        signature_hash: hash,
        inferred_return_evidence: None,
    })
}

fn extract_class_public_surface(cls: &oxc_ast::ast::Class, source_text: &str) -> String {
    // Heritage belongs to identity: a base swap can silently drop inherited public members.
    let header = &source_text[cls.span.start as usize..cls.body.span.start as usize];
    format_class_public_surface(cls, header, source_text)
}

fn format_class_public_surface(
    cls: &oxc_ast::ast::Class,
    header: &str,
    source_text: &str,
) -> String {
    let mut member_sigs = Vec::new();
    for elem in &cls.body.body {
        if let Some(sig) = extract_class_element_signature(elem, source_text) {
            member_sigs.push(sig);
        }
    }
    format!("{} {{ {} }}", header.trim(), member_sigs.join("; "))
}

fn extract_class_element_signature(
    elem: &oxc_ast::ast::ClassElement,
    source_text: &str,
) -> Option<String> {
    match elem {
        oxc_ast::ast::ClassElement::MethodDefinition(method) => {
            if method.accessibility == Some(oxc_ast::ast::TSAccessibility::Private) {
                return None;
            }
            let body_start = method
                .value
                .body
                .as_ref()
                .map(|b| b.span.start as usize)
                .unwrap_or(method.span.end as usize);
            let sig_part = &source_text[method.span.start as usize..body_start];
            Some(sig_part.trim().to_string())
        }
        oxc_ast::ast::ClassElement::PropertyDefinition(prop) => {
            if prop.accessibility == Some(oxc_ast::ast::TSAccessibility::Private) {
                return None;
            }
            let prop_sig = &source_text[prop.span.start as usize..prop.span.end as usize];
            Some(prop_sig.trim().to_string())
        }
        oxc_ast::ast::ClassElement::TSIndexSignature(idx_sig) => {
            let sig = &source_text[idx_sig.span.start as usize..idx_sig.span.end as usize];
            Some(sig.trim().to_string())
        }
        _ => None,
    }
}
