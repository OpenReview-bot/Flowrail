use flowrail_core::graph::{CodebaseGraph, NodeRole, SemanticNode};
use flowrail_mcp::server::McpStdioServer;
use flowrail_mcp::tools::CorridorMcpEngine;
use serde_json::{Value, json};
use std::fs;
use std::io::Cursor;
use std::path::{Path, PathBuf};

fn temp_dir(prefix: &str) -> PathBuf {
    let path = std::env::temp_dir().join(format!(
        "{}_{}_{}",
        prefix,
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos()
    ));
    let _ = fs::remove_dir_all(&path);
    fs::create_dir_all(&path).unwrap();
    path
}

fn run_session(input: &str) -> Vec<Value> {
    run_session_with_engine(
        CodebaseGraph::new(),
        &temp_dir("flowrail_stdio_envelope"),
        input,
    )
}

fn run_session_with_engine(graph: CodebaseGraph, dir: &Path, input: &str) -> Vec<Value> {
    let engine = CorridorMcpEngine::new(dir.to_path_buf(), graph, false);
    let mut server = McpStdioServer::new(engine);
    let mut out: Vec<u8> = Vec::new();
    server
        .run_loop(Cursor::new(input.as_bytes().to_vec()), &mut out)
        .unwrap();
    let text = String::from_utf8(out).unwrap();
    text.lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect()
}

/// (name, input, expected [(id, Some(error code) | None for a result response)])
struct Case {
    name: &'static str,
    input: &'static str,
    expected: Vec<(Value, Option<i64>)>,
}

#[test]
fn test_stdio_envelope_validation_table() {
    let cases = vec![
        Case {
            name: "parse error keeps -32700 with null id",
            input: "{invalid",
            expected: vec![(Value::Null, Some(-32700))],
        },
        Case {
            name: "JSON scalar is an invalid request, not method-not-found",
            input: "42",
            expected: vec![(Value::Null, Some(-32600))],
        },
        Case {
            name: "JSON string is an invalid request",
            input: "\"hello\"",
            expected: vec![(Value::Null, Some(-32600))],
        },
        Case {
            name: "JSON array is an invalid request",
            input: "[]",
            expected: vec![(Value::Null, Some(-32600))],
        },
        Case {
            name: "wrong jsonrpc version rejected with id preserved",
            input: r#"{"jsonrpc":"1.0","id":1,"method":"tools/list"}"#,
            expected: vec![(json!(1), Some(-32600))],
        },
        Case {
            name: "missing jsonrpc version rejected with id preserved",
            input: r#"{"id":2,"method":"tools/list"}"#,
            expected: vec![(json!(2), Some(-32600))],
        },
        Case {
            name: "missing method rejected with id preserved",
            input: r#"{"jsonrpc":"2.0","id":3}"#,
            expected: vec![(json!(3), Some(-32600))],
        },
        Case {
            name: "non-string method rejected with id preserved",
            input: r#"{"jsonrpc":"2.0","id":4,"method":7}"#,
            expected: vec![(json!(4), Some(-32600))],
        },
        Case {
            name: "object id cannot be echoed, error id stays null",
            input: r#"{"jsonrpc":"2.0","id":{"a":1},"method":"tools/list"}"#,
            expected: vec![(Value::Null, Some(-32600))],
        },
        Case {
            name: "boolean id cannot be echoed, error id stays null",
            input: r#"{"jsonrpc":"2.0","id":true,"method":"tools/list"}"#,
            expected: vec![(Value::Null, Some(-32600))],
        },
        Case {
            name: "valid tools/list request keeps its response",
            input: r#"{"jsonrpc":"2.0","id":5,"method":"tools/list"}"#,
            expected: vec![(json!(5), None)],
        },
        Case {
            name: "valid initialize request preserves a string id",
            input: r#"{"jsonrpc":"2.0","id":"req-1","method":"initialize"}"#,
            expected: vec![(json!("req-1"), None)],
        },
        Case {
            name: "unknown method on a valid envelope stays -32601",
            input: r#"{"jsonrpc":"2.0","id":6,"method":"nope"}"#,
            expected: vec![(json!(6), Some(-32601))],
        },
        Case {
            name: "valid notification produces no response",
            input: r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#,
            expected: vec![],
        },
        Case {
            name: "request without an id is a notification and produces no response",
            input: r#"{"jsonrpc":"2.0","method":"tools/list"}"#,
            expected: vec![],
        },
        Case {
            name: "malformed notification still receives -32600",
            input: r#"{"jsonrpc":"1.0","method":"notifications/initialized"}"#,
            expected: vec![(Value::Null, Some(-32600))],
        },
        Case {
            name: "mixed session answers requests and errors, stays silent for notifications",
            input: "{\"jsonrpc\":\"2.0\",\"id\":7,\"method\":\"tools/list\"}\n\
                    {\"jsonrpc\":\"2.0\",\"method\":\"notifications/initialized\"}\n\
                    42",
            expected: vec![(json!(7), None), (Value::Null, Some(-32600))],
        },
    ];

    for case in &cases {
        let responses = run_session(case.input);
        assert_eq!(
            responses.len(),
            case.expected.len(),
            "case '{}': expected {} response(s), got {:?}",
            case.name,
            case.expected.len(),
            responses
        );
        for (resp, (expected_id, expected_code)) in responses.iter().zip(case.expected.iter()) {
            assert_eq!(
                &resp["id"], expected_id,
                "case '{}': wrong id in {:?}",
                case.name, resp
            );
            assert_eq!(resp["jsonrpc"], "2.0", "case '{}'", case.name);
            match expected_code {
                Some(code) => {
                    assert_eq!(
                        resp["error"]["code"],
                        json!(code),
                        "case '{}': wrong error code in {:?}",
                        case.name,
                        resp
                    );
                    assert!(
                        resp.get("result").is_none(),
                        "case '{}': error response must not carry a result: {:?}",
                        case.name,
                        resp
                    );
                }
                None => {
                    assert!(
                        resp.get("result").is_some(),
                        "case '{}': expected a result response, got {:?}",
                        case.name,
                        resp
                    );
                    assert!(
                        resp.get("error").is_none(),
                        "case '{}': result response must not carry an error: {:?}",
                        case.name,
                        resp
                    );
                }
            }
        }
    }
}

#[test]
fn test_malformed_envelope_does_not_invoke_tools() {
    let dir = temp_dir("flowrail_stdio_no_invoke");
    fs::create_dir_all(dir.join("src")).unwrap();
    fs::write(dir.join("src/service.ts"), "export class OrderService {}\n").unwrap();

    let mut graph = CodebaseGraph::new();
    graph.upsert_node(SemanticNode {
        symbol_id: "src/service.ts#OrderService".to_string(),
        display_name: "OrderService".to_string(),
        file_path: "src/service.ts".to_string(),
        byte_range: (0, 30),
        line_range: (1, 2),
        role: NodeRole::EntryGate,
        signature_hash: "hash_order".to_string(),
        mutates_domain_state: false,
        is_exported: true,
    });

    let artifact = dir.join(".flowrail/artifacts/latest.json");
    let call = |version: &str| {
        format!(
            r#"{{"jsonrpc":"{}","id":1,"method":"tools/call","params":{{"name":"corridor_open","arguments":{{"entry_symbol":"src/service.ts#OrderService","intent":"READ_FLOW"}}}}}}"#,
            version
        )
    };

    // Wrong-version tools/call must be rejected with -32600 before dispatch:
    // no tool runs, so no corridor artifact is written.
    let responses = run_session_with_engine(graph.clone(), &dir, &call("1.0"));
    assert_eq!(responses.len(), 1);
    assert_eq!(responses[0]["error"]["code"], json!(-32600));
    assert!(
        !artifact.exists(),
        "malformed envelope must not invoke tools (no artifact written)"
    );

    // Control: the same call with a valid envelope does dispatch and writes it.
    let responses = run_session_with_engine(graph, &dir, &call("2.0"));
    assert_eq!(responses.len(), 1);
    assert!(
        responses[0].get("result").is_some(),
        "valid envelope must dispatch: {:?}",
        responses[0]
    );
    assert!(
        artifact.exists(),
        "control call must have invoked corridor_open"
    );

    let _ = fs::remove_dir_all(&dir);
}
