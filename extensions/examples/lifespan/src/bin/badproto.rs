//! Test double: answers `initialize` with an unsupported protocol version.
//! Used by host failure tests; not a real extension.

use std::io::{self, BufRead, Write};

use serde_json::{Value, json};

fn main() {
    let stdin = io::stdin();
    let mut stdout = io::stdout();
    for line in stdin.lock().lines() {
        let Ok(line) = line else { break };
        if line.trim().is_empty() {
            continue;
        }
        let request: Value = match serde_json::from_str(&line) {
            Ok(value) => value,
            Err(_) => continue,
        };
        let Some(id) = request.get("id").cloned() else {
            continue;
        };
        let result = if request.get("method").and_then(Value::as_str) == Some("initialize") {
            json!({
                "protocol_version": 99,
                "extension": {"id": "lifespan", "name": "bad", "version": "0.0.0"}
            })
        } else {
            json!({})
        };
        let response = json!({"jsonrpc": "2.0", "id": id, "result": result});
        if serde_json::to_writer(&mut stdout, &response).is_err() {
            break;
        }
        if stdout.write_all(b"\n").is_err() || stdout.flush().is_err() {
            break;
        }
    }
}
