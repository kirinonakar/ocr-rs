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
        Self::with_model_dir(None)
    }
    fn with_model_dir(model_dir: Option<&std::path::Path>) -> Self {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_ocr-rs-cli"));
        if let Some(dir) = model_dir {
            cmd.arg("--model-dir").arg(dir);
        }
        let mut child = cmd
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
        [
            "models_status",
            "models_download",
            "ocr",
            "ocr_batch",
            "ocr_result"
        ]
    );
    let download = &tools["tools"][1];
    assert_eq!(
        download["inputSchema"]["properties"]["ocr_only"]["default"],
        false
    );
    for tool in &tools["tools"].as_array().unwrap()[2..4] {
        let properties = &tool["inputSchema"]["properties"];
        assert_eq!(properties["use_layout_deform"]["type"], "boolean");
        assert_eq!(properties["use_layout_deform"]["default"], false);
        assert_eq!(properties["translate"]["type"], "string");
        assert!(properties["translate"].get("default").is_none());
        assert_eq!(properties["max_chars"]["default"], 32_000);
    }
    let read = &tools["tools"][4]["inputSchema"];
    assert_eq!(read["required"], json!(["result_id"]));
    assert_eq!(read["properties"]["max_chars"]["minimum"], 1);
    assert_eq!(read["properties"]["max_chars"]["default"], 32_000);
    assert_eq!(read["additionalProperties"], false);
    let status = client.request(
        3,
        "tools/call",
        json!({"name":"models_status","arguments":{}}),
    );
    assert!(
        status["structuredContent"]["ready"].is_boolean(),
        "{status}"
    );
    let data = &status["structuredContent"];
    assert!(data["translator_ready"].is_boolean());
    let all = data["download_bytes"].as_u64().unwrap();
    let ocr = data["ocr_download_bytes"].as_u64().unwrap();
    assert!(ocr > 0 && ocr < all);
    for bytes in [all, ocr] {
        let size = format!("{:.2} GB", bytes as f64 / 1e9);
        assert!(download["description"].as_str().unwrap().contains(&size));
    }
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
fn result_lookup_accepts_only_session_handles_without_loading_ocr() {
    let dir = tempfile::tempdir_in(".").unwrap();
    let mut client = Client::with_model_dir(Some(dir.path()));
    client.handshake();
    for (id, args, message) in [
        (
            2,
            json!({"result_id":"../elsewhere.txt"}),
            "expired result_id",
        ),
        (3, json!({"result_id":"x","max_chars":0}), "max_chars"),
        (
            4,
            json!({"result_id":"x","max_chars":1_000_001}),
            "max_chars",
        ),
        (
            5,
            json!({"result_id":"x","path":"README.md"}),
            "unknown field",
        ),
    ] {
        let result = client.request(
            id,
            "tools/call",
            json!({"name":"ocr_result","arguments":args}),
        );
        assert_eq!(result["isError"], true, "{result}");
        assert!(
            result["content"][0]["text"]
                .as_str()
                .unwrap()
                .contains(message),
            "{result}"
        );
    }
}

#[test]
fn rejects_oversized_limit_and_missing_translator_before_loading_ocr() {
    let dir = tempfile::tempdir_in(".").unwrap();
    let path = dir.path().join("empty.png");
    std::fs::write(&path, b"").unwrap();
    let mut client = Client::with_model_dir(Some(dir.path()));
    client.handshake();
    for (id, args, message) in [
        (2, json!({"path":path, "max_chars":1_000_001}), "max_chars"),
        (3, json!({"path":path, "translate":"Korean"}), "Hy-MT3"),
    ] {
        let response = client.request(id, "tools/call", json!({"name":"ocr","arguments":args}));
        assert_eq!(response["isError"], true, "{response}");
        assert!(
            response["content"][0]["text"]
                .as_str()
                .unwrap()
                .contains(message),
            "{response}"
        );
    }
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
    let mut args =
        json!({"path":"tmp/fixtures/한글 日本語.png","max_chars":1,"include_boxes":true});
    let limited = client.request(4, "tools/call", json!({"name":"ocr","arguments":args}));
    assert_eq!(limited["isError"], false, "{limited}");
    assert_eq!(limited["structuredContent"]["inline_omitted"], true);
    assert_eq!(limited["structuredContent"]["files"], json!([]));
    let id = &limited["structuredContent"]["result_id"];
    assert!(id.is_string());
    let read = client.request(
        5,
        "tools/call",
        json!({"name":"ocr_result","arguments":{"result_id":id}}),
    );
    assert_eq!(read["isError"], false, "{read}");
    assert!(
        read["structuredContent"]["text"]
            .as_str()
            .unwrap()
            .contains("日本語")
    );
    let read = client.request(
        6,
        "tools/call",
        json!({"name":"ocr_result","arguments":{"result_id":id,"format":"json"}}),
    );
    let page: Value =
        serde_json::from_str(read["structuredContent"]["text"].as_str().unwrap()).unwrap();
    assert!(page["blocks"][0]["lines"].is_array());
    args["output_dir"] = json!(out.path());
    args["formats"] = json!(["json"]);
    let saved = client.request(7, "tools/call", json!({"name":"ocr","arguments":args}));
    assert_eq!(saved["isError"], false, "{saved}");
    let result = &saved["structuredContent"];
    assert_eq!(result["inline_omitted"], true);
    assert!(result.get("markdown").is_none() && result.get("pages").is_none());
    let file = result["files"][0].as_str().unwrap();
    let json: Value = serde_json::from_slice(&std::fs::read(file).unwrap()).unwrap();
    assert!(json["pages"][0]["blocks"][0]["lines"].is_array());
}
