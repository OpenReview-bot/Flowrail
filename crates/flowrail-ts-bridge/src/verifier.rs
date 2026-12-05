use anyhow::Result;
use oxc_allocator::Allocator;
use oxc_parser::Parser;
use oxc_span::SourceType;
use std::path::Path;
use std::process::Command;

/// Outcome of a gate verification. Syntax and compiler results stay separate
/// so a compiler that never ran can never look like a clean typecheck.
pub struct GateVerification {
    pub diagnostics: Vec<String>,
    pub syntax_clean: bool,
    /// True only when the compiler process actually executed and completed.
    pub typecheck_ran: bool,
}

pub struct TsGateVerifier;

impl TsGateVerifier {
    /// Tier 1 (<2ms): Fast AST syntax check via oxc_parser.
    /// Tier 2 (Optional): Runs incremental `tsc --noEmit` filtered to the target file.
    pub fn verify_gate_edit(
        workspace_root: &Path,
        relative_file_path: &str,
        proposed_source: &str,
        run_full_typecheck: bool,
    ) -> Result<GateVerification> {
        Self::verify_gate_edit_with_compiler(
            workspace_root,
            relative_file_path,
            proposed_source,
            run_full_typecheck,
            Path::new("npx"),
        )
    }

    /// `compiler` is the launcher invoked as `<compiler> tsc --noEmit --pretty false`;
    /// tests substitute a fake launcher to exercise compiler failure modes.
    pub fn verify_gate_edit_with_compiler(
        workspace_root: &Path,
        relative_file_path: &str,
        proposed_source: &str,
        run_full_typecheck: bool,
        compiler: &Path,
    ) -> Result<GateVerification> {
        let mut diagnostics = Vec::new();
        let file_path = workspace_root.join(relative_file_path);

        // Tier 1: OXC ultra-fast syntax validation
        let allocator = Allocator::default();
        let source_type = SourceType::from_path(&file_path)
            .unwrap_or_default()
            .with_typescript(true);
        let parse_res = Parser::new(&allocator, proposed_source, source_type).parse();

        for err in parse_res.errors {
            diagnostics.push(format!("[Syntax Error] {}: {}", relative_file_path, err));
        }

        let syntax_clean = diagnostics.is_empty();
        if !syntax_clean || !run_full_typecheck {
            return Ok(GateVerification {
                diagnostics,
                syntax_clean,
                typecheck_ran: false,
            });
        }

        // Tier 2: Stage the candidate bytes over the target file so tsc
        // compiles the exact proposed revision instead of the pre-edit
        // working tree, then restore the original bytes so verification
        // stays non-destructive.
        let original_bytes = std::fs::read(&file_path).ok();
        let staged = match file_path.parent() {
            Some(parent) => std::fs::create_dir_all(parent),
            None => Ok(()),
        }
        .and_then(|_| std::fs::write(&file_path, proposed_source));
        if staged.is_err() {
            diagnostics.push(format!(
                "[Type Check Error] Could not stage candidate bytes for {}; full verification did not run.",
                relative_file_path
            ));
            return Ok(GateVerification {
                diagnostics,
                syntax_clean,
                typecheck_ran: false,
            });
        }

        let mut typecheck_ran = false;
        let child = match Command::new(compiler)
            .arg("tsc")
            .arg("--noEmit")
            .arg("--pretty")
            .arg("false")
            .current_dir(workspace_root)
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
        {
            Ok(c) => Some(c),
            Err(e) => {
                // Fail closed: a compiler that cannot start is not a clean typecheck.
                diagnostics.push(format!(
                    "[Type Check Unavailable] Could not launch `{}` to run tsc: {}",
                    compiler.display(),
                    e
                ));
                None
            }
        };

        if let Some(child) = child {
            match run_command_with_timeout(child, std::time::Duration::from_secs(10)) {
                Ok(out) => {
                    typecheck_ran = true;
                    if !out.status.success() {
                        parse_tsc_diagnostics(&out, relative_file_path, &mut diagnostics);
                    }
                }
                Err(true) => {
                    diagnostics.push(format!(
                        "[Type Check Timeout] tsc process exceeded 10s limit on {}",
                        relative_file_path
                    ));
                }
                Err(false) => {
                    diagnostics.push(format!(
                        "[Type Check Failed] tsc process errored before completing on {}",
                        relative_file_path
                    ));
                }
            }
        }

        // Restore the pre-edit working tree exactly as verification found it.
        match &original_bytes {
            Some(bytes) => {
                let _ = std::fs::write(&file_path, bytes);
            }
            None => {
                let _ = std::fs::remove_file(&file_path);
            }
        }

        Ok(GateVerification {
            diagnostics,
            syntax_clean,
            typecheck_ran,
        })
    }
}

fn parse_tsc_diagnostics(
    out: &std::process::Output,
    relative_file_path: &str,
    diagnostics: &mut Vec<String>,
) {
    let before = diagnostics.len();
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    let combined = format!("{}\n{}", stdout, stderr);
    for line in combined.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        if line.contains(relative_file_path) {
            diagnostics.push(format!("[Type Error] {}", line));
        } else if line.to_lowercase().contains("error") {
            // Global/project errors name no target file; keep them visible instead of dropping them.
            diagnostics.push(format!("[Type Check Error] {}", line));
        }
    }
    if diagnostics.len() == before {
        // Fail closed: a nonzero exit with no classifiable line is still a failed typecheck.
        diagnostics.push(format!(
            "[Type Check Failed] tsc exited with {} and produced no classifiable diagnostics",
            out.status
        ));
    }
}

fn run_command_with_timeout(
    mut child: std::process::Child,
    timeout: std::time::Duration,
) -> Result<std::process::Output, bool> {
    let start = std::time::Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(_)) => return child.wait_with_output().map_err(|_| false),
            Ok(None) if start.elapsed() >= timeout => {
                let _ = child.kill();
                return Err(true);
            }
            Ok(None) => std::thread::sleep(std::time::Duration::from_millis(50)),
            Err(_) => return Err(false),
        }
    }
}
