use anyhow::Result;
use oxc_allocator::Allocator;
use oxc_parser::Parser;
use oxc_span::SourceType;
use std::path::Path;
use std::process::Command;

pub struct TsGateVerifier;

impl TsGateVerifier {
    /// Tier 1 (<2ms): Fast AST syntax check via oxc_parser.
    /// Tier 2 (Optional): Runs incremental `tsc --noEmit` filtered to the target file.
    pub fn verify_gate_edit(
        workspace_root: &Path,
        relative_file_path: &str,
        proposed_source: &str,
        run_full_typecheck: bool,
    ) -> Result<Vec<String>> {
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

        if !diagnostics.is_empty() || !run_full_typecheck {
            return Ok(diagnostics);
        }

        // Tier 2: Incremental tsc check with process timeout
        let child = match Command::new("npx")
            .arg("tsc")
            .arg("--noEmit")
            .arg("--pretty")
            .arg("false")
            .current_dir(workspace_root)
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
        {
            Ok(c) => c,
            Err(_) => return Ok(diagnostics),
        };

        match run_command_with_timeout(child, std::time::Duration::from_secs(10)) {
            Ok(out) if !out.status.success() => {
                parse_tsc_diagnostics(&out, relative_file_path, &mut diagnostics);
            }
            Err(true) => {
                diagnostics.push(format!(
                    "[Type Check Timeout] tsc process exceeded 10s limit on {}",
                    relative_file_path
                ));
            }
            _ => {}
        }

        Ok(diagnostics)
    }
}

fn parse_tsc_diagnostics(
    out: &std::process::Output,
    relative_file_path: &str,
    diagnostics: &mut Vec<String>,
) {
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    let combined = format!("{}\n{}", stdout, stderr);
    for line in combined.lines() {
        if line.starts_with(relative_file_path) || line.contains(relative_file_path) {
            diagnostics.push(format!("[Type Error] {}", line));
        }
    }
}

// Pipe buffers are finite, so a verbose child blocks until its output is read; capture is capped but draining never stops.
const MAX_CAPTURED_PIPE_BYTES: usize = 8 * 1024 * 1024;

fn drain_pipe<R: std::io::Read + Send + 'static>(mut pipe: R) -> std::thread::JoinHandle<Vec<u8>> {
    std::thread::spawn(move || {
        let mut captured = Vec::new();
        let mut buf = [0u8; 8192];
        loop {
            match pipe.read(&mut buf) {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    let room = MAX_CAPTURED_PIPE_BYTES.saturating_sub(captured.len());
                    captured.extend_from_slice(&buf[..n.min(room)]);
                }
            }
        }
        captured
    })
}

fn run_command_with_timeout(
    mut child: std::process::Child,
    timeout: std::time::Duration,
) -> Result<std::process::Output, bool> {
    let stdout = child.stdout.take().map(drain_pipe);
    let stderr = child.stderr.take().map(drain_pipe);
    let start = std::time::Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                let stdout = stdout.and_then(|h| h.join().ok()).unwrap_or_default();
                let stderr = stderr.and_then(|h| h.join().ok()).unwrap_or_default();
                return Ok(std::process::Output {
                    status,
                    stdout,
                    stderr,
                });
            }
            Ok(None) if start.elapsed() >= timeout => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(true);
            }
            Ok(None) => std::thread::sleep(std::time::Duration::from_millis(50)),
            Err(_) => return Err(false),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use std::process::Stdio;

    const HELPER_MODE_ENV: &str = "FLOWRAIL_VERIFIER_TEST_HELPER";
    const HELPER_PAYLOAD_BYTES: usize = 2 * 1024 * 1024;

    fn spawn_helper(mode: &str) -> std::process::Child {
        Command::new(std::env::current_exe().unwrap())
            .arg("verifier_helper_child")
            .arg("--nocapture")
            .env(HELPER_MODE_ENV, mode)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap()
    }

    // Re-invoked as a child process by spawn_helper; a no-op in the normal suite.
    #[test]
    fn verifier_helper_child() {
        let Ok(mode) = std::env::var(HELPER_MODE_ENV) else {
            return;
        };
        match mode.as_str() {
            "verbose" => {
                let chunk = [b'x'; 64 * 1024];
                let mut out = std::io::stdout().lock();
                let mut err = std::io::stderr().lock();
                for _ in 0..HELPER_PAYLOAD_BYTES / chunk.len() {
                    out.write_all(&chunk).unwrap();
                    err.write_all(&chunk).unwrap();
                }
                out.flush().unwrap();
                err.flush().unwrap();
            }
            "small" => {
                println!("hello stdout");
                eprintln!("hello stderr");
            }
            "hang" => loop {
                std::thread::sleep(std::time::Duration::from_secs(60));
            },
            _ => {}
        }
    }

    #[test]
    fn test_run_command_drains_large_output_on_both_streams() {
        let child = spawn_helper("verbose");
        let out = run_command_with_timeout(child, std::time::Duration::from_secs(30))
            .unwrap_or_else(|timed_out| {
                panic!("verbose child must finish (timed_out={timed_out})")
            });
        assert!(out.status.success());
        // The helper is the test binary itself, so harness chatter shares the pipes; count payload bytes instead.
        let payload_in = |bytes: &[u8]| bytes.iter().filter(|&&b| b == b'x').count();
        assert_eq!(payload_in(&out.stdout), HELPER_PAYLOAD_BYTES);
        assert_eq!(payload_in(&out.stderr), HELPER_PAYLOAD_BYTES);
    }

    #[test]
    fn test_run_command_captures_small_output() {
        let child = spawn_helper("small");
        let out = run_command_with_timeout(child, std::time::Duration::from_secs(30))
            .unwrap_or_else(|timed_out| panic!("small child must finish (timed_out={timed_out})"));
        assert!(out.status.success());
        assert!(String::from_utf8_lossy(&out.stdout).contains("hello stdout"));
        assert!(String::from_utf8_lossy(&out.stderr).contains("hello stderr"));
    }

    #[test]
    fn test_run_command_timeout_terminates_hanging_child() {
        let child = spawn_helper("hang");
        let start = std::time::Instant::now();
        let result = run_command_with_timeout(child, std::time::Duration::from_millis(500));
        assert_eq!(result.unwrap_err(), true, "hanging child must time out");
        assert!(
            start.elapsed() < std::time::Duration::from_secs(10),
            "hanging child must be killed and reaped promptly"
        );
    }
}
