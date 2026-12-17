use serde_json::{Value, json};
use std::{
    io::{BufRead, BufReader, Write},
    process::{Child, Command, Stdio},
    sync::mpsc::{self, Receiver},
    time::Duration,
};

struct Client {
    child: Child,
    output: Receiver<String>,
    progress: usize,
}
impl Client {
    fn start() -> Self {
        let mut child = Command::new(env!("CARGO_BIN_EXE_ocr-rs-cli"))
            .args(["mcp", "--allow-root", "."])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let out = child.stdout.take().unwrap();
        let (tx, output) = mpsc::channel();
        std::thread::spawn(move || {
            for line in BufReader::new(out).lines() {
                if tx.send(line.unwrap()).is_err() {
                    break;
                }
            }
        });
        Self {
            child,
            output,
            progress: 0,
        }
    }

    fn send(&mut self, request: Value) {
        writeln!(self.child.stdin.as_mut().unwrap(), "{request}").unwrap();
    }
    fn request(&mut self, id: i64, method: &str, params: Value) -> Value {
        self.send(json!({"jsonrpc":"2.0","method":method,"params":params,"id":id}));
        loop {
            let msg = self
                .output
                .recv_timeout(Duration::from_secs(90))
                .expect("MCP reply");
            let msg: Value =
                serde_json::from_str(&msg).unwrap_or_else(|_| panic!("non-JSON on stdout: {msg}"));
            if msg["method"] == "notifications/progress" {
                self.progress += 1;
                continue;
            }
            assert_eq!(msg["id"], id, "{msg}");
            assert!(msg.get("error").is_none(), "{msg}");
            return msg["result"].clone();
        }
    }
    fn handshake(&mut self) {
        let result=self.request(1,"initialize",json!({"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"test","version":"1.0"}}));
        assert_eq!(result["serverInfo"]["name"], "ocr-rs");
        self.send(json!({"jsonrpc":"2.0","method":"notifications/initialized"}));
    }
}
impl Drop for Client {
    fn drop(&mut self) {
        drop(self.child.stdin.take());
        for _ in 0..100 {
            if self.child.try_wait().unwrap().is_some() {
                return;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
        assert!(std::thread::panicking(), "MCP did not exit on EOF");
    }
}

#[test]
fn handshake_list_status_and_allow_root() {
    let mut client = Client::start();
    client.handshake();
    let tools = client.request(2, "tools/list", json!({}));
    let names = tools["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap())
        .collect::<Vec<_>>();
    assert_eq!(
        names,
        ["models_status", "models_download", "ocr", "ocr_batch"]
    );
    let status = client.request(
        3,
        "tools/call",
        json!({"name":"models_status","arguments":{}}),
    );
    assert!(
        status["structuredContent"]["ready"].is_boolean(),
        "{status}"
    );
    let bad = client.request(
        4,
        "tools/call",
        json!({"name":"ocr","arguments":{"path":"../elsewhere.png"}}),
    );
    assert_eq!(bad["isError"], true, "{bad}");
    assert!(
        bad["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("Path is outside the allowed folders"),
        "{bad}"
    );
}

#[test]
#[ignore = "requires models download and tests/fixtures.ps1 tmp/fixtures"]
fn native_mcp_single_and_batch() {
    let mut client = Client::start();
    client.handshake();
    let result=client.request(2,"tools/call",json!({"name":"ocr","arguments":{"path":"tmp/fixtures/한글 日本語.png","include_boxes":true},"_meta":{"progressToken":"scan"}}));
    assert!(!result["isError"].as_bool().unwrap(), "{result}");
    assert!(
        result["structuredContent"]["markdown"]
            .as_str()
            .unwrap()
            .contains("日本語"),
        "{result}"
    );
    assert!(result["structuredContent"]["pages"][0]["blocks"][0]["lines"].is_array());
    assert!(client.progress > 0);
    let out = tempfile::tempdir_in(".").unwrap();
    let result=client.request(3,"tools/call",json!({"name":"ocr_batch","arguments":{"paths":["tmp/fixtures/formula.png","tmp/fixtures/table.png"],"output_dir":out.path(),"formats":["md","pdf","html"]}}));
    assert_eq!(result["structuredContent"]["failures"], 0, "{result}");
    assert_eq!(std::fs::read_dir(out.path()).unwrap().count(), 6);
    assert!(
        std::fs::read_to_string(out.path().join("table.ocr.md"))
            .unwrap()
            .contains("Busan")
    );
}
