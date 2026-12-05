use serde_json::Value;
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WorkspacePackage {
    pub name: String,
    pub rel_dir: PathBuf,
    pub main: Option<String>,
    pub types: Option<String>,
    pub exports: HashMap<String, String>,
}

/// Compiler options made effective by resolving a tsconfig `extends` chain.
/// Relative values are rebased to absolute directories at load time so each
/// option keeps the origin semantics tsc gives it: it resolves against the
/// directory of the config file that declared it.
#[derive(Debug, Default)]
struct EffectiveOptions {
    base_url: Option<PathBuf>,
    /// Path alias targets plus the absolute directory they are relative to.
    paths: Option<(HashMap<String, Vec<String>>, PathBuf)>,
}

#[derive(Debug, Clone, Default)]
pub struct TsConfigResolver {
    pub base_url: Option<String>,
    pub paths: HashMap<String, Vec<String>>,
    pub packages: HashMap<String, WorkspacePackage>,
}

impl TsConfigResolver {
    /// Loads tsconfig.json (resolving its `extends` chain) and discovers all monorepo
    /// workspace packages from workspace_root, safely stripping comments and trailing
    /// commas (jsonc support) and indexing package.json manifests.
    pub fn load_from_workspace(workspace_root: &Path) -> Option<Self> {
        let mut resolver = Self::default();
        let mut has_config = false;

        let tsconfig_path = workspace_root.join("tsconfig.json");
        if tsconfig_path.exists()
            && let Some(effective) = Self::load_effective_options(&tsconfig_path, &mut Vec::new())
        {
            has_config = true;
            let root_abs = Self::normalize_absolute(workspace_root);
            if let Some(base_abs) = &effective.base_url {
                resolver.base_url = Some(
                    Self::relative_path(&root_abs, base_abs)
                        .to_string_lossy()
                        .into_owned(),
                );
            }
            if let Some((paths, paths_base)) = &effective.paths {
                // resolve_module joins targets onto the effective baseUrl dir,
                // so rebase inherited targets onto that same dir.
                let join_base = effective
                    .base_url
                    .clone()
                    .unwrap_or_else(|| root_abs.clone());
                for (pattern, targets) in paths {
                    let rebased: Vec<String> = targets
                        .iter()
                        .map(|target| {
                            let target_abs = Self::normalize_absolute(&paths_base.join(target));
                            Self::relative_path(&join_base, &target_abs)
                                .to_string_lossy()
                                .into_owned()
                        })
                        .collect();
                    resolver.paths.insert(pattern.clone(), rebased);
                }
            }
        }

        // Discover monorepo packages (pnpm, npm/yarn workspaces, Lerna, Turborepo)
        resolver.discover_workspace_packages(workspace_root);
        if !resolver.packages.is_empty() {
            has_config = true;
        }

        if has_config { Some(resolver) } else { None }
    }

    /// Loads a tsconfig file and resolves its `extends` chain (string or array,
    /// later entries win) into effective compiler options. Returns None when the
    /// file itself cannot be read or parsed; a missing or cyclic extends entry
    /// only skips that entry, with a tracing diagnostic.
    fn load_effective_options(
        config_path: &Path,
        chain: &mut Vec<PathBuf>,
    ) -> Option<EffectiveOptions> {
        let identity = Self::normalize_absolute(config_path);
        if chain.contains(&identity) {
            tracing::warn!(
                "tsconfig extends cycle detected at {}; ignoring the cyclic entry",
                config_path.display()
            );
            return Some(EffectiveOptions::default());
        }
        let content = match fs::read_to_string(config_path) {
            Ok(content) => content,
            Err(err) => {
                tracing::warn!("failed to read tsconfig {}: {err}", config_path.display());
                return None;
            }
        };
        let clean_json = Self::strip_trailing_commas(&Self::strip_jsonc_comments(&content));
        let parsed: Value = match serde_json::from_str(&clean_json) {
            Ok(parsed) => parsed,
            Err(err) => {
                tracing::warn!("failed to parse tsconfig {}: {err}", config_path.display());
                return None;
            }
        };

        let config_dir = config_path
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_default();
        chain.push(identity);
        let mut effective = EffectiveOptions::default();
        for spec in Self::extends_specs(&parsed) {
            match Self::resolve_extends(&config_dir, &spec) {
                Some(base_path) => {
                    if let Some(base) = Self::load_effective_options(&base_path, chain) {
                        if base.base_url.is_some() {
                            effective.base_url = base.base_url;
                        }
                        if base.paths.is_some() {
                            effective.paths = base.paths;
                        }
                    }
                }
                None => {
                    tracing::warn!(
                        "tsconfig extends target '{spec}' referenced from {} was not found",
                        config_path.display()
                    );
                }
            }
        }
        chain.pop();

        if let Some(compiler_options) = parsed.get("compilerOptions") {
            if let Some(base_url) = compiler_options.get("baseUrl").and_then(|v| v.as_str()) {
                effective.base_url = Some(Self::normalize_absolute(&config_dir.join(base_url)));
            }
            if let Some(paths_obj) = compiler_options.get("paths").and_then(|v| v.as_object()) {
                let mut paths = HashMap::new();
                for (pattern, targets) in paths_obj {
                    if let Some(targets_arr) = targets.as_array() {
                        let list: Vec<String> = targets_arr
                            .iter()
                            .filter_map(|t| t.as_str().map(|s| s.to_string()))
                            .collect();
                        paths.insert(pattern.clone(), list);
                    }
                }
                // Paths resolve against the baseUrl in force for the config that
                // declares them, else against that config's own directory.
                let paths_base = effective
                    .base_url
                    .clone()
                    .unwrap_or_else(|| Self::normalize_absolute(&config_dir));
                effective.paths = Some((paths, paths_base));
            }
        }

        Some(effective)
    }

    fn extends_specs(parsed: &Value) -> Vec<String> {
        match parsed.get("extends") {
            Some(Value::String(spec)) => vec![spec.clone()],
            Some(Value::Array(specs)) => specs
                .iter()
                .filter_map(|s| s.as_str().map(|s| s.to_string()))
                .collect(),
            _ => Vec::new(),
        }
    }

    /// Resolves an `extends` specifier the way tsc does: relative specifiers
    /// against the declaring config's directory, bare specifiers through
    /// node_modules lookup walking up from that directory.
    fn resolve_extends(config_dir: &Path, spec: &str) -> Option<PathBuf> {
        let spec_path = Path::new(spec);
        if spec.starts_with('.') || spec_path.is_absolute() {
            let candidate = if spec_path.is_absolute() {
                spec_path.to_path_buf()
            } else {
                config_dir.join(spec_path)
            };
            return Self::probe_config_file(&candidate);
        }
        let mut dir = Some(config_dir);
        while let Some(current) = dir {
            if let Some(found) = Self::probe_config_file(&current.join("node_modules").join(spec)) {
                return Some(found);
            }
            dir = current.parent();
        }
        None
    }

    fn probe_config_file(candidate: &Path) -> Option<PathBuf> {
        if candidate.is_file() {
            return Some(candidate.to_path_buf());
        }
        // tsc appends the .json extension when the specifier omits it.
        let mut with_json = candidate.as_os_str().to_owned();
        with_json.push(".json");
        let with_json = PathBuf::from(with_json);
        if with_json.is_file() {
            return Some(with_json);
        }
        None
    }

    /// Normalizes a path to absolute form, resolving `.`/`..` components
    /// lexically (unlike normalize_path, the root component is preserved).
    fn normalize_absolute(p: &Path) -> PathBuf {
        let abs = if p.is_absolute() {
            p.to_path_buf()
        } else {
            std::env::current_dir().unwrap_or_default().join(p)
        };
        let mut out = PathBuf::new();
        for comp in abs.components() {
            match comp {
                std::path::Component::CurDir => {}
                std::path::Component::ParentDir => {
                    out.pop();
                }
                c => out.push(c.as_os_str()),
            }
        }
        out
    }

    /// Expresses `target` relative to the directory `base` (both absolute and
    /// normalized), using `..` segments where the paths diverge.
    fn relative_path(base: &Path, target: &Path) -> PathBuf {
        let base_parts: Vec<std::path::Component> = base.components().collect();
        let target_parts: Vec<std::path::Component> = target.components().collect();
        let mut common = 0;
        while common < base_parts.len()
            && common < target_parts.len()
            && base_parts[common] == target_parts[common]
        {
            common += 1;
        }
        let mut out = PathBuf::new();
        for _ in common..base_parts.len() {
            out.push("..");
        }
        for part in &target_parts[common..] {
            out.push(part.as_os_str());
        }
        if out.as_os_str().is_empty() {
            out.push(".");
        }
        out
    }

    /// Discovers all workspace packages defined across a monorepo by scanning for package.json
    /// files (e.g. in packages/*, apps/*, libs/*) without traversing node_modules.
    pub fn discover_workspace_packages(&mut self, workspace_root: &Path) {
        let mut queue = vec![(workspace_root.to_path_buf(), 0usize)];
        let ignored_dirs = [
            "node_modules",
            ".git",
            "dist",
            "build",
            "target",
            ".turbo",
            ".next",
            ".corridor",
        ];

        while let Some((curr_dir, depth)) = queue.pop() {
            if depth > 4 {
                continue;
            }

            let entries = match fs::read_dir(&curr_dir) {
                Ok(e) => e,
                Err(_) => continue,
            };

            for entry in entries.flatten() {
                let file_type = match entry.file_type() {
                    Ok(ft) => ft,
                    Err(_) => continue,
                };
                let path = entry.path();
                let file_name = entry.file_name();
                let name_str = file_name.to_string_lossy();

                if file_type.is_dir() {
                    if !ignored_dirs.iter().any(|d| *d == name_str) {
                        queue.push((path, depth + 1));
                    }
                } else if file_type.is_file()
                    && name_str == "package.json"
                    && let Ok(content) = fs::read_to_string(&path)
                    && let Ok(parsed) = serde_json::from_str::<Value>(&content)
                    && let Some(pkg_name) = parsed.get("name").and_then(|v| v.as_str())
                    && !pkg_name.trim().is_empty()
                {
                    let rel_dir = match curr_dir.strip_prefix(workspace_root) {
                        Ok(r) => Self::normalize_path(r),
                        Err(_) => PathBuf::new(),
                    };

                    let main = parsed
                        .get("main")
                        .and_then(|v| v.as_str())
                        .map(|s| s.to_string());
                    let types = parsed
                        .get("types")
                        .or_else(|| parsed.get("typings"))
                        .and_then(|v| v.as_str())
                        .map(|s| s.to_string());

                    let mut exports_map = HashMap::new();
                    if let Some(exports_val) = parsed.get("exports") {
                        Self::extract_exports(exports_val, &mut exports_map);
                    }

                    self.packages.insert(
                        pkg_name.to_string(),
                        WorkspacePackage {
                            name: pkg_name.to_string(),
                            rel_dir,
                            main,
                            types,
                            exports: exports_map,
                        },
                    );
                }
            }
        }
    }

    fn extract_exports(exports_val: &Value, map: &mut HashMap<String, String>) {
        if let Some(s) = exports_val.as_str() {
            map.insert(".".to_string(), s.to_string());
        } else if let Some(obj) = exports_val.as_object() {
            for (key, val) in obj {
                if let Some(target_str) = val.as_str() {
                    map.insert(key.clone(), target_str.to_string());
                } else if let Some(cond_obj) = val.as_object() {
                    let target = cond_obj
                        .get("types")
                        .or_else(|| cond_obj.get("import"))
                        .or_else(|| cond_obj.get("default"))
                        .or_else(|| cond_obj.get("require"))
                        .and_then(|v| v.as_str());
                    if let Some(t) = target {
                        map.insert(key.clone(), t.to_string());
                    }
                }
            }
        }
    }

    /// Normalizes import specifiers by stripping `npm:` or `workspace:` protocols
    /// and package version tags (e.g. `npm:@ecommerce/core@^1.0.0/tax` -> `@ecommerce/core/tax`).
    pub fn clean_specifier(specifier: &str) -> String {
        let trimmed = specifier.trim();
        let without_protocol = if let Some(s) = trimmed.strip_prefix("npm:") {
            s
        } else if let Some(s) = trimmed.strip_prefix("workspace:") {
            s
        } else {
            trimmed
        };

        if without_protocol.starts_with('@') {
            if let Some(slash_idx) = without_protocol.find('/') {
                let scope = &without_protocol[..slash_idx];
                let rest = &without_protocol[slash_idx + 1..];
                if let Some(at_idx) = rest.find('@') {
                    let name = &rest[..at_idx];
                    let after_ver = &rest[at_idx + 1..];
                    let subpath = if let Some(next_slash) = after_ver.find('/') {
                        &after_ver[next_slash..]
                    } else {
                        ""
                    };
                    return format!("{}/{}{}", scope, name, subpath);
                }
            }
        } else if let Some(at_idx) = without_protocol.find('@') {
            let name = &without_protocol[..at_idx];
            let after_ver = &without_protocol[at_idx + 1..];
            let subpath = if let Some(next_slash) = after_ver.find('/') {
                &after_ver[next_slash..]
            } else {
                ""
            };
            return format!("{}{}", name, subpath);
        }

        without_protocol.to_string()
    }

    /// Strips single-line (//) and multi-line (/* */) comments while respecting string literals.
    pub fn strip_jsonc_comments(input: &str) -> String {
        let mut result = String::with_capacity(input.len());
        let mut chars = input.chars().peekable();
        let mut in_string = false;
        let mut escape = false;

        while let Some(c) = chars.next() {
            if in_string {
                result.push(c);
                if escape {
                    escape = false;
                } else if c == '\\' {
                    escape = true;
                } else if c == '"' {
                    in_string = false;
                }
            } else if c == '"' {
                in_string = true;
                result.push(c);
            } else if c == '/' {
                if let Some(&next_c) = chars.peek() {
                    if next_c == '/' {
                        // Skip until newline
                        chars.next();
                        for nc in chars.by_ref() {
                            if nc == '\n' {
                                result.push('\n');
                                break;
                            }
                        }
                    } else if next_c == '*' {
                        // Skip until */
                        chars.next();
                        let mut prev = ' ';
                        for nc in chars.by_ref() {
                            if prev == '*' && nc == '/' {
                                break;
                            }
                            if nc == '\n' {
                                result.push('\n');
                            }
                            prev = nc;
                        }
                    } else {
                        result.push(c);
                    }
                } else {
                    result.push(c);
                }
            } else {
                result.push(c);
            }
        }
        result
    }

    /// Removes commas directly preceding a closing `}` or `]` (JSONC trailing commas),
    /// while respecting string literals. Run after `strip_jsonc_comments`.
    pub fn strip_trailing_commas(input: &str) -> String {
        let chars: Vec<char> = input.chars().collect();
        let mut result = String::with_capacity(input.len());
        let mut in_string = false;
        let mut escape = false;
        let mut i = 0;

        while i < chars.len() {
            let c = chars[i];
            if in_string {
                result.push(c);
                if escape {
                    escape = false;
                } else if c == '\\' {
                    escape = true;
                } else if c == '"' {
                    in_string = false;
                }
                i += 1;
            } else if c == '"' {
                in_string = true;
                result.push(c);
                i += 1;
            } else if c == ',' {
                // A comma is trailing when only whitespace separates it from a closing bracket.
                let mut j = i + 1;
                while j < chars.len() && chars[j].is_whitespace() {
                    j += 1;
                }
                if j >= chars.len() || (chars[j] != '}' && chars[j] != ']') {
                    result.push(c);
                }
                i += 1;
            } else {
                result.push(c);
                i += 1;
            }
        }
        result
    }

    /// Normalizes a path by resolving '.' and '..' components without filesystem access.
    pub fn normalize_path(p: &Path) -> PathBuf {
        let mut components = Vec::new();
        for comp in p.components() {
            match comp {
                std::path::Component::CurDir => {}
                std::path::Component::ParentDir => {
                    components.pop();
                }
                std::path::Component::Normal(c) => {
                    components.push(c);
                }
                _ => {}
            }
        }
        let mut out = PathBuf::new();
        for c in components {
            out.push(c);
        }
        out
    }

    /// Resolves an import specifier against discovered monorepo workspace packages.
    pub fn resolve_workspace_package(
        &self,
        workspace_root: &Path,
        specifier: &str,
    ) -> Option<PathBuf> {
        let clean_spec = Self::clean_specifier(specifier);

        // 1. Exact match on package name (root package entry)
        if let Some(pkg) = self.packages.get(&clean_spec) {
            let pkg_abs = workspace_root.join(&pkg.rel_dir);

            // Priority a: exports["."]
            if let Some(exp_target) = pkg.exports.get(".") {
                let cand = pkg_abs.join(exp_target);
                if let Some(resolved) = Self::probe_extensions(&cand)
                    && let Ok(rel) = resolved.strip_prefix(workspace_root)
                {
                    return Some(Self::normalize_path(rel));
                }
            }

            // Priority b: types field
            if let Some(ref types) = pkg.types {
                let cand = pkg_abs.join(types);
                if let Some(resolved) = Self::probe_extensions(&cand)
                    && let Ok(rel) = resolved.strip_prefix(workspace_root)
                {
                    return Some(Self::normalize_path(rel));
                }
            }

            // Priority c: main field
            if let Some(ref main) = pkg.main {
                let cand = pkg_abs.join(main);
                if let Some(resolved) = Self::probe_extensions(&cand)
                    && let Ok(rel) = resolved.strip_prefix(workspace_root)
                {
                    return Some(Self::normalize_path(rel));
                }
            }

            // Priority d: Standard src/index.ts or index.ts conventions
            let standard_entrypoints = [
                pkg_abs.join("src/index.ts"),
                pkg_abs.join("src/index.tsx"),
                pkg_abs.join("index.ts"),
                pkg_abs.join("index.tsx"),
            ];
            for cand in standard_entrypoints {
                if let Some(resolved) = Self::probe_extensions(&cand)
                    && let Ok(rel) = resolved.strip_prefix(workspace_root)
                {
                    return Some(Self::normalize_path(rel));
                }
            }
        }

        // 2. Subpath package export match (e.g. @ecommerce/core/tax)
        let mut pkg_names: Vec<&String> = self.packages.keys().collect();
        pkg_names.sort_by_key(|k| std::cmp::Reverse(k.len()));

        for pkg_name in pkg_names {
            let pkg = &self.packages[pkg_name];
            if clean_spec.starts_with(pkg_name) {
                let remainder = &clean_spec[pkg_name.len()..];
                if let Some(subpath) = remainder.strip_prefix('/') {
                    let pkg_abs = workspace_root.join(&pkg.rel_dir);

                    // a) Exact subpath in exports (e.g. "./tax")
                    let subpath_key = format!("./{}", subpath);
                    if let Some(exp_target) = pkg.exports.get(&subpath_key) {
                        let cand = pkg_abs.join(exp_target);
                        if let Some(resolved) = Self::probe_extensions(&cand)
                            && let Ok(rel) = resolved.strip_prefix(workspace_root)
                        {
                            return Some(Self::normalize_path(rel));
                        }
                    }

                    // b) Wildcard in exports (e.g. "./*" -> "./src/*.ts")
                    if let Some(wildcard_target) = pkg.exports.get("./*") {
                        let substituted = wildcard_target.replace('*', subpath);
                        let cand = pkg_abs.join(&substituted);
                        if let Some(resolved) = Self::probe_extensions(&cand)
                            && let Ok(rel) = resolved.strip_prefix(workspace_root)
                        {
                            return Some(Self::normalize_path(rel));
                        }
                    }

                    // c) Direct relative probing in package src or root
                    let cand_src = pkg_abs.join("src").join(subpath);
                    if let Some(resolved) = Self::probe_extensions(&cand_src)
                        && let Ok(rel) = resolved.strip_prefix(workspace_root)
                    {
                        return Some(Self::normalize_path(rel));
                    }

                    let cand_root = pkg_abs.join(subpath);
                    if let Some(resolved) = Self::probe_extensions(&cand_root)
                        && let Ok(rel) = resolved.strip_prefix(workspace_root)
                    {
                        return Some(Self::normalize_path(rel));
                    }
                }
            }
        }

        None
    }

    /// Resolves an import specifier (e.g. `./checkout.service`, `@/modules/order`, `@ecommerce/core`, or `npm:@ecommerce/tax@^1.0.0`)
    /// relative to the importing file, tsconfig path aliases, and monorepo workspace packages.
    /// Returns the resolved normalized relative path from `workspace_root` if found on disk.
    pub fn resolve_module(
        &self,
        workspace_root: &Path,
        importing_file: &Path,
        specifier: &str,
    ) -> Option<PathBuf> {
        let clean = Self::clean_specifier(specifier);
        if clean.is_empty() {
            return None;
        }

        // Case 1: Relative or root-relative imports (starts with '.' or '/')
        if clean.starts_with('.') || clean.starts_with('/') {
            let candidate_abs = if let Some(stripped) = clean.strip_prefix('/') {
                workspace_root.join(stripped)
            } else {
                let parent_dir = importing_file.parent().unwrap_or(Path::new(""));
                workspace_root.join(parent_dir).join(&clean)
            };
            if let Some(resolved) = Self::probe_extensions(&candidate_abs)
                && let Ok(rel) = resolved.strip_prefix(workspace_root)
            {
                return Some(Self::normalize_path(rel));
            }
            return None;
        }

        // Case 2: tsconfig paths matching
        let base_dir = if let Some(ref base) = self.base_url {
            if base == "." || base == "./" {
                workspace_root.to_path_buf()
            } else {
                workspace_root.join(base)
            }
        } else {
            workspace_root.to_path_buf()
        };

        // TypeScript precedence: exact patterns first, then wildcards by longest prefix.
        let mut patterns: Vec<(&String, &Vec<String>)> = self.paths.iter().collect();
        patterns.sort_by(|(a, _), (b, _)| {
            let rank = |p: &str| match p.split_once('*') {
                None => (0, std::cmp::Reverse(0)),
                Some((prefix, _)) => (1, std::cmp::Reverse(prefix.len())),
            };
            rank(a).cmp(&rank(b)).then_with(|| a.cmp(b))
        });

        for (pattern, targets) in patterns {
            if let Some((prefix, suffix)) = pattern.split_once('*') {
                if clean.starts_with(prefix) && clean.ends_with(suffix) {
                    let wildcard = &clean[prefix.len()..clean.len() - suffix.len()];
                    for target in targets {
                        let substituted = target.replace('*', wildcard);
                        let candidate_abs = base_dir.join(&substituted);
                        if let Some(resolved) = Self::probe_extensions(&candidate_abs)
                            && let Ok(rel) = resolved.strip_prefix(workspace_root)
                        {
                            return Some(Self::normalize_path(rel));
                        }
                    }
                }
            } else if pattern == &clean {
                for target in targets {
                    let candidate_abs = base_dir.join(target);
                    if let Some(resolved) = Self::probe_extensions(&candidate_abs)
                        && let Ok(rel) = resolved.strip_prefix(workspace_root)
                    {
                        return Some(Self::normalize_path(rel));
                    }
                }
            }
        }

        // Case 3: Monorepo workspace packages (pnpm, npm/yarn workspaces, Lerna, Turborepo, npm: aliases)
        if let Some(resolved) = self.resolve_workspace_package(workspace_root, &clean) {
            return Some(resolved);
        }

        // Case 4: baseUrl fallback
        if self.base_url.is_some() {
            let candidate_abs = base_dir.join(&clean);
            if let Some(resolved) = Self::probe_extensions(&candidate_abs)
                && let Ok(rel) = resolved.strip_prefix(workspace_root)
            {
                return Some(Self::normalize_path(rel));
            }
        }

        None
    }

    /// Checks for standard TypeScript/JavaScript file extensions and directory index files.
    /// Supports NodeNext/ESM imports where `.js`/`.mjs`/`.jsx` specifiers map to `.ts`/`.mts`/`.tsx` files on disk.
    fn probe_extensions(base_abs: &Path) -> Option<PathBuf> {
        // Direct file match
        if base_abs.is_file() {
            return Some(base_abs.to_path_buf());
        }

        let base_str = base_abs.to_string_lossy();
        let clean_base = if let Some(stripped) = base_str.strip_suffix(".js") {
            stripped
        } else if let Some(stripped) = base_str.strip_suffix(".jsx") {
            stripped
        } else if let Some(stripped) = base_str.strip_suffix(".mjs") {
            stripped
        } else if let Some(stripped) = base_str.strip_suffix(".cjs") {
            stripped
        } else {
            &base_str
        };

        let candidates = [
            PathBuf::from(format!("{}.ts", clean_base)),
            PathBuf::from(format!("{}.tsx", clean_base)),
            PathBuf::from(format!("{}.d.ts", clean_base)),
            PathBuf::from(format!("{}.mts", clean_base)),
            PathBuf::from(format!("{}.cts", clean_base)),
            PathBuf::from(format!("{}.js", clean_base)),
            PathBuf::from(format!("{}.jsx", clean_base)),
            base_abs.join("index.ts"),
            base_abs.join("index.tsx"),
            base_abs.join("index.d.ts"),
            base_abs.join("index.js"),
        ];

        candidates.into_iter().find(|cand| cand.is_file())
    }
}
