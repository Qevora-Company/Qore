//! Local model/agent client for the versioned Qore session protocol.
//! The caller chooses the executable and root, not the model.

use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Read, Write};
use std::path::Path;
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};

pub struct Client {
    child: Child,
    input: ChildStdin,
    output: BufReader<ChildStdout>,
    next_id: u64,
}

impl Client {
    pub fn start(executable: &Path, root: &Path, source: bool) -> Result<Self, String> {
        let mut command = Command::new(executable);
        command.arg("session").arg(root).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::inherit());
        if source {
            command.arg("--source");
        }
        let mut child = command.spawn().map_err(|e| e.to_string())?;
        let input = child.stdin.take().expect("piped stdin");
        let output = BufReader::new(child.stdout.take().expect("piped stdout"));
        Ok(Self { child, input, output, next_id: 0 })
    }

    /// Returns the whole protocol response, including compiler diagnostics on
    /// failed requests. Transport errors are returned separately.
    pub fn request(&mut self, op: &str, params: Value) -> Result<Value, String> {
        let mut request = params.as_object().cloned().ok_or("params must be an object")?;
        if request.contains_key("id") || request.contains_key("op") {
            return Err("params cannot override id or op".into());
        }
        self.next_id = self.next_id.checked_add(1).ok_or("request ID exhausted")?;
        let id = self.next_id;
        request.insert("op".into(), json!(op));
        request.insert("id".into(), json!(id));
        let line = serde_json::to_string(&request).map_err(|e| e.to_string())?;
        if line.len() >= 65536 {
            return Err("request exceeds session size limit".into());
        }
        writeln!(self.input, "{line}").and_then(|()| self.input.flush()).map_err(|e| e.to_string())?;
        let mut response = Vec::new();
        let size = (&mut self.output).take(1024 * 1024 + 1).read_until(b'\n', &mut response).map_err(|e| e.to_string())?;
        if size == 0 || size > 1024 * 1024 || !response.ends_with(b"\n") {
            let _ = self.child.kill();
            return Err("missing, oversized or incomplete response".into());
        }
        let value: Value = serde_json::from_slice(&response).map_err(|e| e.to_string())?;
        if value.get("schema").and_then(Value::as_u64) != Some(1)
            || value.get("id").and_then(Value::as_u64) != Some(id)
            || !value["ok"].is_boolean()
        {
            let _ = self.child.kill();
            return Err("invalid protocol schema or request ID".into());
        }
        Ok(value)
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}
