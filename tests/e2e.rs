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
fn e2e_korboard_cli_http_webui_mcp_wal_and_pqc_decisions() {
    let bin = env!("CARGO_BIN_EXE_korboard");
    let ts = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
    let dir = std::path::PathBuf::from(format!("{}/korboard_e2e_{ts}", std::env::temp_dir().display()));
    let ws = std::path::PathBuf::from(format!("{}/ws", dir.display()));
    fs::create_dir_all(&ws).unwrap();

    // 1. CLI Channels, Posts (secret scrubbing + @mention + prompt-injection flag), Threads, DMs
    assert!(Command::new(bin)
        .args(["channel", "create", "engineering", "--topic", "Core devs + AI", "--dir", ws.to_str().unwrap()])
        .output()
        .unwrap()
        .status
        .success());
    let post = Command::new(bin)
        .args(["post", "engineering", "Hello @agent-1 please check sk-99887766", "--as", "alice", "--dir", ws.to_str().unwrap()])
        .output()
        .unwrap();
    assert!(post.status.success());

    let hist = Command::new(bin)
        .args(["history", "engineering", "--dir", ws.to_str().unwrap()])
        .output()
        .unwrap();
    let hist_s = String::from_utf8_lossy(&hist.stdout);
    assert!(hist_s.contains("[TOKEN_REDACTED]"));
    assert!(!hist_s.contains("sk-99887766"));

    assert!(Command::new(bin)
        .args(["dm", "alice", "bob", "Private DM hello", "--dir", ws.to_str().unwrap()])
        .output()
        .unwrap()
        .status
        .success());

    // 2. CLI Tasks + Quorum Decisions with FIPS 204 ML-DSA-65 Receipt + Attachments + Notifications
    assert!(Command::new(bin)
        .args(["task-create", "Verify PQC board", "--assignee", "agent-1", "--dir", ws.to_str().unwrap()])
        .output()
        .unwrap()
        .status
        .success());
    assert!(Command::new(bin)
        .args(["task-done", "1", "--dir", ws.to_str().unwrap()])
        .output()
        .unwrap()
        .status
        .success());

    assert!(Command::new(bin)
        .args(["decision-propose", "Adopt KorBoard", "--quorum", "2", "--as", "alice", "--dir", ws.to_str().unwrap()])
        .output()
        .unwrap()
        .status
        .success());
    assert!(Command::new(bin)
        .args(["decision-vote", "1", "--as", "alice", "--yes", "--pq-seed", "board-pqc-seed", "--dir", ws.to_str().unwrap()])
        .output()
        .unwrap()
        .status
        .success());
    let vote2 = Command::new(bin)
        .args(["decision-vote", "1", "--as", "bob", "--yes", "--pq-seed", "board-pqc-seed", "--dir", ws.to_str().unwrap()])
        .output()
        .unwrap();
    assert!(vote2.status.success());
    assert!(String::from_utf8_lossy(&vote2.stdout).contains("PQ_RECEIPT="));

    let att_src = std::path::PathBuf::from(format!("{}/spec.md", dir.display()));
    fs::write(&att_src, "# KorBoard Spec").unwrap();
    assert!(Command::new(bin)
        .args(["attach", "engineering", att_src.to_str().unwrap(), "--as", "alice", "--dir", ws.to_str().unwrap()])
        .output()
        .unwrap()
        .status
        .success());

    let notif = Command::new(bin)
        .args(["notify", "agent-1", "--ack", "--dir", ws.to_str().unwrap()])
        .output()
        .unwrap();
    assert!(String::from_utf8_lossy(&notif.stdout).contains("UNREAD"));

    // Verify SHA-256 WAL chain
    assert!(Command::new(bin).args(["verify-ledger", "--dir", ws.to_str().unwrap()]).output().unwrap().status.success());

    // 3. Live Interactive Web UI & HTTP REST API Server
    let mut ui_srv = Command::new(bin)
        .args(["ui", "--dir", ws.to_str().unwrap(), "--listen", "127.0.0.1:0"])
        .stdout(Stdio::piped())
        .spawn()
        .expect("spawn korboard ui");
    let mut reader = BufReader::new(ui_srv.stdout.take().unwrap());
    let mut line = String::new();
    reader.read_line(&mut line).unwrap();
    let addr = line.trim().strip_prefix("KORBOARD_UI_LISTENING ").expect("ui banner").to_string();

    let (c_home, b_home) = http_req(&addr, "GET", "/", "");
    assert_eq!(c_home, 200);
    assert!(b_home.contains("KorBoard"));

    let post_body = ["channel=engineering", "thread_id=1", "sender=agent-1", "body=Reply+via+HTTP+API"].join("&");
    let (c_post, _) = http_req(&addr, "POST", "/api/post", &post_body);
    assert_eq!(c_post, 200);

    let (c_msgs, b_msgs) = http_req(&addr, "GET", "/api/messages?channel=engineering", "");
    assert_eq!(c_msgs, 200);
    assert!(b_msgs.contains("Reply via HTTP API"));

    let (c_decs, b_decs) = http_req(&addr, "GET", "/api/decisions", "");
    assert_eq!(c_decs, 200);
    assert!(b_decs.contains("APPROVED"));
    assert!(b_decs.contains("\"has_pqc\":true"));

    let (c_ver, b_ver) = http_req(&addr, "GET", "/api/verify", "");
    assert_eq!(c_ver, 200);
    assert!(b_ver.contains("WAL VALID"));

    let _ = http_req(&addr, "GET", "/shutdown", "");
    let _ = ui_srv.wait();

    // 4. MCP Stdio JSON-RPC 2.0 Server
    let mut mcp_srv = Command::new(bin)
        .args(["mcp", "--dir", ws.to_str().unwrap()])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    {
        let mut sin = mcp_srv.stdin.take().unwrap();
        writeln!(sin, "{{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"initialize\"}}").unwrap();
        writeln!(sin, "{{\"jsonrpc\":\"2.0\",\"id\":2,\"method\":\"tools/list\"}}").unwrap();
        writeln!(sin, "{{\"jsonrpc\":\"2.0\",\"id\":3,\"method\":\"tools/call\",\"params\":{{\"name\":\"post_message\",\"arguments\":{{\"channel\":\"engineering\",\"sender\":\"mcp-agent\",\"body\":\"MCP hello\"}}}}}}").unwrap();
        writeln!(sin, "{{\"jsonrpc\":\"2.0\",\"id\":4,\"method\":\"tools/call\",\"params\":{{\"name\":\"read_channel\",\"arguments\":{{\"channel\":\"engineering\"}}}}}}").unwrap();
    }
    let mcp_out = mcp_srv.wait_with_output().unwrap();
    assert!(mcp_out.status.success());
    let mcp_s = String::from_utf8_lossy(&mcp_out.stdout);
    assert!(mcp_s.contains("\"korboard\""));
    assert!(mcp_s.contains("MCP hello"));

    let _ = fs::remove_dir_all(&dir);
}
