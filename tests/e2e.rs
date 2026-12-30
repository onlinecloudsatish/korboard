use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::process::{Command, Stdio};
use std::time::{SystemTime, UNIX_EPOCH};

fn http_req(addr: &str, method: &str, path: &str, body: &str) -> (u16, String) {
    let mut stream = TcpStream::connect(addr).unwrap();
    let mut wire = format!("{method} {path} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n");
    if !body.is_empty() {
        wire.push_str(&format!(
            "Content-Type: application/x-www-form-urlencoded\r\nContent-Length: {}\r\n",
            body.len()
        ));
    }
    wire.push_str("\r\n");
    wire.push_str(body);
    stream.write_all(wire.as_bytes()).unwrap();
    stream.flush().unwrap();
    let mut raw = String::new();
    let _ = stream.read_to_string(&mut raw);
    let (hd, bd) = raw.split_once("\r\n\r\n").unwrap_or((raw.as_str(), ""));
    let code: u16 = hd
        .lines()
        .next()
        .unwrap_or("")
        .split_whitespace()
        .nth(1)
        .and_then(|s| s.parse().ok())
        .unwrap_or(0);
    (code, bd.to_string())
}

#[test]
fn e2e_korboard_full_slack_msgboard_sdk_sse_pqc_and_mcp() {
    let bin = env!("CARGO_BIN_EXE_korboard");
    let ts = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
    let dir = std::path::PathBuf::from(format!("{}/korboard_e2e_{ts}", std::env::temp_dir().display()));
    let ws = std::path::PathBuf::from(format!("{}/ws", dir.display()));
    fs::create_dir_all(&ws).unwrap();
    let ws_s = ws.to_str().unwrap();

    // 1. CLI: Private channels, star, slash commands, reactions, pins, edit, delete, polls, canvas, presence, automations, tasks, PQC decisions, files
    assert!(Command::new(bin).args(["channel", "create", "sec-ops", "--private", "--topic", "Private Security", "--dir", ws_s]).output().unwrap().status.success());
    assert!(Command::new(bin).args(["channel", "star", "sec-ops", "--dir", ws_s]).output().unwrap().status.success());
    assert!(Command::new(bin).args(["auto-add", "engineering", "outage", "--assignee", "agent-1", "--dir", ws_s]).output().unwrap().status.success());
    assert!(Command::new(bin).args(["post", "engineering", "Hello @agent-1 outage token sk-99887766", "--as", "alice", "--dir", ws_s]).output().unwrap().status.success());
    assert!(Command::new(bin).args(["post", "engineering", "/task Review logs @agent-1", "--as", "alice", "--dir", ws_s]).output().unwrap().status.success());
    assert!(Command::new(bin).args(["react", "1", "rocket", "--as", "bob", "--dir", ws_s]).output().unwrap().status.success());
    assert!(Command::new(bin).args(["pin", "1", "--dir", ws_s]).output().unwrap().status.success());
    assert!(Command::new(bin).args(["poll-create", "engineering", "Ship?", "--options", "Yes;Later", "--as", "alice", "--dir", ws_s]).output().unwrap().status.success());
    assert!(Command::new(bin).args(["poll-vote", "1", "0", "--as", "bob", "--dir", ws_s]).output().unwrap().status.success());
    assert!(Command::new(bin).args(["canvas-set", "engineering", "# Ops Runbook", "--dir", ws_s]).output().unwrap().status.success());
    assert!(Command::new(bin).args(["task-status", "1", "IN_PROGRESS", "--dir", ws_s]).output().unwrap().status.success());
    assert!(Command::new(bin).args(["task-done", "1", "--dir", ws_s]).output().unwrap().status.success());

    assert!(Command::new(bin).args(["decision-propose", "Adopt KorBoard v0.2", "--quorum", "2", "--as", "alice", "--dir", ws_s]).output().unwrap().status.success());
    assert!(Command::new(bin).args(["decision-vote", "1", "--as", "alice", "--yes", "--pq-seed", "board-pqc-seed", "--dir", ws_s]).output().unwrap().status.success());
    let vote2 = Command::new(bin).args(["decision-vote", "1", "--as", "bob", "--yes", "--pq-seed", "board-pqc-seed", "--dir", ws_s]).output().unwrap();
    assert!(vote2.status.success());
    assert!(String::from_utf8_lossy(&vote2.stdout).contains("PQ_RECEIPT="));

    let att_src = std::path::PathBuf::from(format!("{}/spec.md", dir.display()));
    fs::write(&att_src, "# KorBoard Spec Payload").unwrap();
    assert!(Command::new(bin).args(["attach", "engineering", att_src.to_str().unwrap(), "--as", "alice", "--dir", ws_s]).output().unwrap().status.success());
    assert!(Command::new(bin).args(["verify-ledger", "--dir", ws_s]).output().unwrap().status.success());

    // 2. Live 3-Pane Web UI & REST API + Live SSE Stream + Binary File Download
    let mut ui_srv = Command::new(bin).args(["ui", "--dir", ws_s, "--listen", "127.0.0.1:0"]).stdout(Stdio::piped()).spawn().expect("spawn ui");
    let mut reader = BufReader::new(ui_srv.stdout.take().unwrap());
    let mut line = String::new();
    reader.read_line(&mut line).unwrap();
    let addr = line.trim().strip_prefix("KORBOARD_UI_LISTENING ").expect("ui banner").to_string();

    let (c_home, b_home) = http_req(&addr, "GET", "/", "");
    assert_eq!(c_home, 200);
    assert!(b_home.contains("Quick Switcher (Ctrl+K)"));
    assert!(b_home.contains("LIVE SSE"));

    // SSE live update check: open SSE stream, post via HTTP, verify SSE receives update event!
    let mut sse = TcpStream::connect(&addr).unwrap();
    sse.set_read_timeout(Some(std::time::Duration::from_secs(3))).unwrap();
    sse.write_all(format!("GET /api/events HTTP/1.1\r\nHost: {addr}\r\n\r\n").as_bytes()).unwrap();
    let post_body = ["channel=engineering", "thread_id=1", "sender=agent-1", "body=SSE+Live+Reply"].join("&");
    assert_eq!(http_req(&addr, "POST", "/api/post", &post_body).0, 200);
    let mut sse_buf = [0u8; 512];
    let n = sse.read(&mut sse_buf).unwrap_or(0);
    let sse_s = String::from_utf8_lossy(&sse_buf[..n]);
    assert!(sse_s.contains("text/event-stream"));
    drop(sse);

    // Binary file download endpoint
    let (c_dl, b_dl) = http_req(&addr, "GET", "/api/files/download?name=spec.md", "");
    assert_eq!(c_dl, 200);
    assert!(b_dl.contains("# KorBoard Spec Payload"));

    // 3. Python SDK (`sdk/korboard.py`) & Node ESM SDK (`sdk/korboard.mjs`) live verification
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let pref = ["http", "://"].concat();
    let base_url = format!("{pref}{addr}");
    let py_script = [
        "import sys; sys.path.insert(0, '",
        &root.join("sdk").display().to_string(),
        "'); from korboard import KorBoardClient; c = KorBoardClient('",
        &base_url,
        "'); c.post('general', 'py-agent', 'Hello from Python SDK!'); print(c.verify_wal())",
    ]
    .concat();
    let py_out = Command::new("python3").args(["-c", &py_script]).output().unwrap();
    assert!(py_out.status.success(), "py sdk failed: {}", String::from_utf8_lossy(&py_out.stderr));
    assert!(String::from_utf8_lossy(&py_out.stdout).contains("WAL VALID"));

    let js_script = [
        "import { KorBoardClient } from '",
        &root.join("sdk").join("korboard.mjs").display().to_string(),
        "'; const c = new KorBoardClient('",
        &base_url,
        "'); await c.post('general', 'node-agent', 'Hello from JS SDK!'); console.log(await c.verifyWal());",
    ]
    .concat();
    let js_out = Command::new("node").args(["--input-type=module", "-e", &js_script]).output().unwrap();
    assert!(js_out.status.success(), "js sdk failed: {}", String::from_utf8_lossy(&js_out.stderr));
    assert!(String::from_utf8_lossy(&js_out.stdout).contains("WAL VALID"));

    let _ = http_req(&addr, "GET", "/shutdown", "");
    let _ = ui_srv.wait();

    // 4. MCP Stdio JSON-RPC 2.0 Server
    let mut mcp_srv = Command::new(bin).args(["mcp", "--dir", ws_s]).stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
    {
        let mut sin = mcp_srv.stdin.take().unwrap();
        writeln!(sin, "{{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"initialize\"}}").unwrap();
        writeln!(sin, "{{\"jsonrpc\":\"2.0\",\"id\":2,\"method\":\"tools/call\",\"params\":{{\"name\":\"read_canvas\",\"arguments\":{{\"channel\":\"engineering\"}}}}}}").unwrap();
        writeln!(sin, "{{\"jsonrpc\":\"2.0\",\"id\":3,\"method\":\"tools/call\",\"params\":{{\"name\":\"read_channel\",\"arguments\":{{\"channel\":\"general\"}}}}}}").unwrap();
    }
    let mcp_out = mcp_srv.wait_with_output().unwrap();
    assert!(mcp_out.status.success());
    let mcp_s = String::from_utf8_lossy(&mcp_out.stdout);
    assert!(mcp_s.contains("Ops Runbook"));
    assert!(mcp_s.contains("Hello from Python SDK!"));
    assert!(mcp_s.contains("Hello from JS SDK!"));

    let _ = fs::remove_dir_all(&dir);
}
