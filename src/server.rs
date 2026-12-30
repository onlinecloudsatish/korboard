//! KorBoard Concurrent HTTP REST API, Live SSE Stream, WOW 3-Pane Web UI, and MCP Server.
//! Pure-Rust std (`TcpListener` + `std::thread::spawn`), zero external dependencies.

use crate::board::{json_esc, BoardState};
use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

fn decode_form_component(s: &str) -> String {
    let plus = s.replace('+', " ");
    let bytes = plus.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            let h = std::str::from_utf8(&bytes[i + 1..i + 3]).unwrap_or("");
            if let Ok(b) = u8::from_str_radix(h, 16) {
                out.push(b);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).to_string()
}

fn parse_form_kv(body: &str) -> BTreeMap<String, String> {
    let mut map = BTreeMap::new();
    for pair in body.split('&') {
        if let Some((k, v)) = pair.split_once('=') {
            map.insert(decode_form_component(k), decode_form_component(v));
        }
    }
    map
}

fn extract_json_str(json: &str, key: &str) -> String {
    let pat = format!("\"{key}\"");
    let Some(pos) = json.find(&pat) else {
        return String::new();
    };
    let rest = json[pos + pat.len()..].trim_start();
    let Some(rest) = rest.strip_prefix(':') else {
        return String::new();
    };
    let rest = rest.trim_start();
    if let Some(after_q) = rest.strip_prefix('"') {
        let mut out = String::new();
        let mut chars = after_q.chars();
        while let Some(c) = chars.next() {
            if c == '\\' {
                if let Some(n) = chars.next() {
                    match n {
                        'n' => out.push('\n'),
                        't' => out.push('\t'),
                        _ => out.push(n),
                    }
                }
            } else if c == '"' {
                break;
            } else {
                out.push(c);
            }
        }
        out
    } else {
        rest.chars()
            .take_while(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
            .collect()
    }
}

fn extract_json_u64(json: &str, key: &str) -> u64 {
    extract_json_str(json, key).parse().unwrap_or(0)
}

// ============================================================================
// MCP Stdio JSON-RPC 2.0 Server
// ============================================================================

pub fn handle_mcp_line(board: &Arc<Mutex<BoardState>>, line: &str) -> Option<String> {
    let t = line.trim();
    if t.is_empty() {
        return None;
    }
    let id_val = extract_json_u64(t, "id");
    let method = extract_json_str(t, "method");
    match method.as_str() {
        "initialize" => Some(format!(
            "{{\"jsonrpc\":\"2.0\",\"id\":{id_val},\"result\":{{\"protocolVersion\":\"2024-11-05\",\"serverInfo\":{{\"name\":\"korboard\",\"version\":\"0.2.0\"}},\"capabilities\":{{\"tools\":{{}}}}}}}}"
        )),
        "tools/list" => Some(format!(
            "{{\"jsonrpc\":\"2.0\",\"id\":{id_val},\"result\":{{\"tools\":[{{\"name\":\"list_channels\"}},{{\"name\":\"read_channel\"}},{{\"name\":\"post_message\"}},{{\"name\":\"react_message\"}},{{\"name\":\"send_dm\"}},{{\"name\":\"list_tasks\"}},{{\"name\":\"create_task\"}},{{\"name\":\"complete_task\"}},{{\"name\":\"propose_decision\"}},{{\"name\":\"vote_decision\"}},{{\"name\":\"read_canvas\"}},{{\"name\":\"update_canvas\"}},{{\"name\":\"read_notifications\"}}]}}}}"
        )),
        "tools/call" => {
            let tname = extract_json_str(t, "name");
            let mut st = board.lock().unwrap();
            let text = match tname.as_str() {
                "list_channels" => st.channels.keys().cloned().collect::<Vec<_>>().join(", "),
                "read_channel" => {
                    let ch = extract_json_str(t, "channel");
                    let eff = if ch.is_empty() { "general" } else { ch.as_str() };
                    st.messages
                        .iter()
                        .filter(|m| m.channel == eff && !m.deleted)
                        .map(|m| format!("[#{} th:{}] {}: {}", m.id, m.thread_id, m.sender, m.body))
                        .collect::<Vec<_>>()
                        .join("\n")
                }
                "post_message" => {
                    let ch = extract_json_str(t, "channel");
                    let sender = extract_json_str(t, "sender");
                    let body = extract_json_str(t, "body");
                    let tid = extract_json_u64(t, "thread_id");
                    match st.post_message(
                        if ch.is_empty() { "general" } else { &ch },
                        tid,
                        if sender.is_empty() { "agent" } else { &sender },
                        &body,
                    ) {
                        Ok(m) => format!("posted msg #{} in #{}{}", m.id, m.channel, if m.flagged_injection { " [INJECTION_FLAGGED]" } else { "" }),
                        Err(e) => format!("error: {e}"),
                    }
                }
                "react_message" => {
                    let mid = extract_json_u64(t, "message_id");
                    let emoji = extract_json_str(t, "emoji");
                    let user = extract_json_str(t, "user");
                    match st.toggle_reaction(mid, if emoji.is_empty() { "thumbsup" } else { &emoji }, &user) {
                        Ok(()) => format!("reacted on #{mid}"),
                        Err(e) => format!("error: {e}"),
                    }
                }
                "send_dm" => {
                    let from = extract_json_str(t, "from");
                    let to = extract_json_str(t, "to");
                    let body = extract_json_str(t, "body");
                    match st.send_dm(&from, &to, &body) {
                        Ok(m) => format!("DM #{} saved in {}", m.id, m.channel),
                        Err(e) => format!("error: {e}"),
                    }
                }
                "list_tasks" => st
                    .tasks
                    .iter()
                    .map(|tk| format!("#{} [{}][{}] {} (@{})", tk.id, tk.status, tk.priority, tk.title, tk.assignee))
                    .collect::<Vec<_>>()
                    .join("\n"),
                "create_task" => {
                    let title = extract_json_str(t, "title");
                    let assignee = extract_json_str(t, "assignee");
                    let creator = extract_json_str(t, "creator");
                    let prio = extract_json_str(t, "priority");
                    match st.create_task_with_prio(&title, &assignee, if creator.is_empty() { "agent" } else { &creator }, if prio.is_empty() { "MED" } else { &prio }) {
                        Ok(tk) => format!("created task #{} for @{}", tk.id, tk.assignee),
                        Err(e) => format!("error: {e}"),
                    }
                }
                "complete_task" => {
                    let tid = extract_json_u64(t, "task_id");
                    match st.complete_task(tid) {
                        Ok(tk) => format!("task #{} DONE", tk.id),
                        Err(e) => format!("error: {e}"),
                    }
                }
                "propose_decision" => {
                    let title = extract_json_str(t, "title");
                    let proposer = extract_json_str(t, "proposer");
                    let q = extract_json_u64(t, "quorum").max(1) as usize;
                    match st.propose_decision(&title, &proposer, q) {
                        Ok(d) => format!("decision #{} OPEN (quorum={})", d.id, d.quorum),
                        Err(e) => format!("error: {e}"),
                    }
                }
                "vote_decision" => {
                    let did = extract_json_u64(t, "decision_id");
                    let voter = extract_json_str(t, "voter");
                    let vote = extract_json_str(t, "vote") != "no";
                    let seed = extract_json_str(t, "pq_seed");
                    let s_opt = if seed.is_empty() { None } else { Some(seed.as_str()) };
                    match st.vote_decision(did, &voter, vote, s_opt) {
                        Ok(d) => format!("decision #{} status={} yes={}/{}", d.id, d.status, d.yes_voters.len(), d.quorum),
                        Err(e) => format!("error: {e}"),
                    }
                }
                "read_canvas" => {
                    let ch = extract_json_str(t, "channel");
                    st.canvases.get(if ch.is_empty() { "general" } else { &ch }).cloned().unwrap_or_default()
                }
                "update_canvas" => {
                    let ch = extract_json_str(t, "channel");
                    let md = extract_json_str(t, "markdown");
                    match st.update_canvas(if ch.is_empty() { "general" } else { &ch }, &md) {
                        Ok(()) => "canvas updated".into(),
                        Err(e) => format!("error: {e}"),
                    }
                }
                "read_notifications" => {
                    let target = extract_json_str(t, "target");
                    st.notifications
                        .iter()
                        .filter(|n| !n.read && (target.is_empty() || n.target == target))
                        .map(|n| format!("[{}] {}", n.target, n.summary))
                        .collect::<Vec<_>>()
                        .join("\n")
                }
                other => format!("unknown tool `{other}`"),
            };
            Some(format!(
                "{{\"jsonrpc\":\"2.0\",\"id\":{id_val},\"result\":{{\"content\":[{{\"type\":\"text\",\"text\":\"{}\"}}]}}}}",
                json_esc(&text)
            ))
        }
        _ => None,
    }
}

pub fn serve_mcp_stdio(ws_dir: &Path) -> Result<(), String> {
    let st = BoardState::open(ws_dir)?;
    let shared = Arc::new(Mutex::new(st));
    let stdin = std::io::stdin();
    let mut stdout = std::io::stdout();
    for line in stdin.lock().lines().map_while(Result::ok) {
        if let Some(reply) = handle_mcp_line(&shared, &line) {
            let _ = writeln!(stdout, "{reply}");
            let _ = stdout.flush();
        }
    }
    Ok(())
}

// ============================================================================
// WOW 3-Pane Slack/Msgboard Web UI + Real-Time SSE + REST API
// ============================================================================

fn render_ui_html() -> String {
    include_str!("../ui/index.html").to_string()
}

fn write_resp_bytes(stream: &mut TcpStream, status: &str, ctype: &str, extra_hdr: &str, body: &[u8]) {
    let head = format!(
        "HTTP/1.1 {status}\r\nContent-Type: {ctype}\r\nContent-Length: {}\r\n{extra_hdr}Connection: close\r\n\r\n",
        body.len()
    );
    let _ = stream.write_all(head.as_bytes());
    let _ = stream.write_all(body);
    let _ = stream.flush();
}

fn write_resp(stream: &mut TcpStream, status: &str, ctype: &str, body: &str) {
    write_resp_bytes(stream, status, ctype, "", body.as_bytes());
}

pub fn serve_http_ui(
    ws_dir: &Path,
    listen_addr: &str,
    on_listen: Option<Arc<Mutex<Option<String>>>>,
) -> Result<(), String> {
    let st = BoardState::open(ws_dir)?;
    let shared = Arc::new(Mutex::new(st));
    let listener = TcpListener::bind(listen_addr)
        .map_err(|e| format!("korboard ui bind `{listen_addr}` failed: {e}"))?;
    let _ = listener.set_nonblocking(true);
    if let Ok(local) = listener.local_addr() {
        let s = local.to_string();
        if let Some(slot) = on_listen {
            *slot.lock().unwrap() = Some(s.clone());
        }
        println!("KORBOARD_UI_LISTENING {s}");
        let _ = std::io::stdout().flush();
    }

    let shutdown = Arc::new(AtomicBool::new(false));
    while !shutdown.load(Ordering::SeqCst) {
        match listener.accept() {
            Ok((mut stream, _)) => {
                let sd = Arc::clone(&shutdown);
                let board = Arc::clone(&shared);
                let ws_path = ws_dir.to_path_buf();
                std::thread::spawn(move || {
                    let _ = stream.set_nonblocking(false);
                    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
                    let mut reader = BufReader::new(match stream.try_clone() {
                        Ok(s) => s,
                        Err(_) => return,
                    });
                    let mut req_line = String::new();
                    if reader.read_line(&mut req_line).is_err() {
                        return;
                    }
                    let mut parts = req_line.split_whitespace();
                    let method = parts.next().unwrap_or("GET");
                    let target = parts.next().unwrap_or("/");
                    let (path_only, query_str) = target.split_once('?').unwrap_or((target, ""));
                    let mut clen = 0usize;
                    loop {
                        let mut hdr = String::new();
                        if reader.read_line(&mut hdr).is_err() || hdr.trim().is_empty() {
                            break;
                        }
                        if let Some((k, v)) = hdr.split_once(':') {
                            if k.trim().eq_ignore_ascii_case("content-length") {
                                clen = v.trim().parse().unwrap_or(0).min(4 * 1024 * 1024);
                            }
                        }
                    }
                    let mut buf = vec![0u8; clen];
                    if clen > 0 {
                        let _ = reader.read_exact(&mut buf);
                    }
                    let body = String::from_utf8_lossy(&buf).to_string();

                    if method == "GET" && path_only == "/" {
                        write_resp(&mut stream, "200 OK", "text/html; charset=utf-8", &render_ui_html());
                    } else if method == "GET" && path_only == "/favicon.ico" {
                        write_resp(&mut stream, "204 No Content", "image/x-icon", "");
                    } else if method == "GET" && path_only == "/api/events" {
                        let hdr = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nCache-Control: no-cache\r\nConnection: keep-alive\r\n\r\n";
                        if stream.write_all(hdr.as_bytes()).is_err() {
                            return;
                        }
                        let mut last_seq = board.lock().unwrap().seq;
                        while !sd.load(Ordering::SeqCst) {
                            std::thread::sleep(Duration::from_millis(250));
                            let cur_seq = board.lock().unwrap().seq;
                            if cur_seq != last_seq {
                                last_seq = cur_seq;
                                let ev = format!("data: {{\"seq\":{cur_seq}}}\n\n");
                                if stream.write_all(ev.as_bytes()).is_err() || stream.flush().is_err() {
                                    break;
                                }
                            } else if stream.write_all(b": keepalive\n\n").is_err() {
                                break;
                            }
                        }
                    } else if method == "GET" && path_only == "/api/channels" {
                        let st = board.lock().unwrap();
                        let arr: Vec<String> = st
                            .channels
                            .values()
                            .map(|c| {
                                format!(
                                    "{{\"name\":\"{}\",\"topic\":\"{}\",\"is_private\":{},\"starred\":{}}}",
                                    json_esc(&c.name),
                                    json_esc(&c.topic),
                                    c.is_private,
                                    c.starred
                                )
                            })
                            .collect();
                        write_resp(&mut stream, "200 OK", "application/json", &format!("[{}]", arr.join(",")));
                    } else if method == "POST" && path_only == "/api/channels" {
                        let form = parse_form_kv(&body);
                        let name = form.get("name").map(|s| s.as_str()).unwrap_or("general");
                        let topic = form.get("topic").map(|s| s.as_str()).unwrap_or("Shared channel");
                        let priv_flag = form.get("private").map(|s| s == "1").unwrap_or(false);
                        let mut st = board.lock().unwrap();
                        if let Some(star) = form.get("star") {
                            let _ = st.star_channel(name, star == "1");
                        }
                        match st.ensure_channel_opts(name, topic, priv_flag, 0) {
                            Ok(ch) => write_resp(&mut stream, "200 OK", "text/plain", &format!("Channel #{ch} ready")),
                            Err(e) => write_resp(&mut stream, "400 Bad Request", "text/plain", &e),
                        }
                    } else if method == "GET" && path_only == "/api/messages" {
                        let qmap = parse_form_kv(query_str);
                        let ch = qmap.get("channel").map(|s| s.as_str()).unwrap_or("general");
                        let th_filter: Option<u64> = qmap.get("thread").and_then(|s| s.parse().ok());
                        let st = board.lock().unwrap();
                        let arr: Vec<String> = st
                            .messages
                            .iter()
                            .filter(|m| {
                                m.channel == ch
                                    && match th_filter {
                                        Some(t) => m.id == t || m.thread_id == t,
                                        None => true,
                                    }
                            })
                            .map(|m| {
                                let reacts: Vec<String> = m
                                    .reactions
                                    .iter()
                                    .map(|(em, us)| format!("{{\"emoji\":\"{}\",\"count\":{}}}", json_esc(em), us.len()))
                                    .collect();
                                format!(
                                    "{{\"id\":{},\"channel\":\"{}\",\"thread_id\":{},\"sender\":\"{}\",\"flagged\":{},\"pinned\":{},\"edited\":{},\"deleted\":{},\"reactions\":[{}],\"body\":\"{}\"}}",
                                    m.id,
                                    json_esc(&m.channel),
                                    m.thread_id,
                                    json_esc(&m.sender),
                                    m.flagged_injection,
                                    m.pinned,
                                    m.edited,
                                    m.deleted,
                                    reacts.join(","),
                                    json_esc(&m.body)
                                )
                            })
                            .collect();
                        write_resp(&mut stream, "200 OK", "application/json", &format!("[{}]", arr.join(",")));
                    } else if method == "POST" && path_only == "/api/post" {
                        let form = parse_form_kv(&body);
                        let ch = form.get("channel").map(|s| s.as_str()).unwrap_or("general");
                        let tid: u64 = form.get("thread_id").and_then(|s| s.parse().ok()).unwrap_or(0);
                        let sender = form.get("sender").map(|s| s.as_str()).unwrap_or("human");
                        let msg = form.get("body").map(|s| s.as_str()).unwrap_or("");
                        let mut st = board.lock().unwrap();
                        match st.post_message(ch, tid, sender, msg) {
                            Ok(m) => write_resp(&mut stream, "200 OK", "text/plain", &format!("Posted #{}", m.id)),
                            Err(e) => write_resp(&mut stream, "400 Bad Request", "text/plain", &e),
                        }
                    } else if method == "POST" && path_only == "/api/message/edit" {
                        let form = parse_form_kv(&body);
                        let mid: u64 = form.get("message_id").and_then(|s| s.parse().ok()).unwrap_or(0);
                        let nb = form.get("body").map(|s| s.as_str()).unwrap_or("");
                        let mut st = board.lock().unwrap();
                        match st.edit_message(mid, nb) {
                            Ok(()) => write_resp(&mut stream, "200 OK", "text/plain", "Edited"),
                            Err(e) => write_resp(&mut stream, "400 Bad Request", "text/plain", &e),
                        }
                    } else if method == "POST" && path_only == "/api/message/delete" {
                        let form = parse_form_kv(&body);
                        let mid: u64 = form.get("message_id").and_then(|s| s.parse().ok()).unwrap_or(0);
                        let mut st = board.lock().unwrap();
                        match st.delete_message(mid) {
                            Ok(()) => write_resp(&mut stream, "200 OK", "text/plain", "Deleted"),
                            Err(e) => write_resp(&mut stream, "400 Bad Request", "text/plain", &e),
                        }
                    } else if method == "POST" && path_only == "/api/react" {
                        let form = parse_form_kv(&body);
                        let mid: u64 = form.get("message_id").and_then(|s| s.parse().ok()).unwrap_or(0);
                        let em = form.get("emoji").map(|s| s.as_str()).unwrap_or("thumbsup");
                        let u = form.get("user").map(|s| s.as_str()).unwrap_or("human");
                        let mut st = board.lock().unwrap();
                        match st.toggle_reaction(mid, em, u) {
                            Ok(()) => write_resp(&mut stream, "200 OK", "text/plain", "Reacted"),
                            Err(e) => write_resp(&mut stream, "400 Bad Request", "text/plain", &e),
                        }
                    } else if method == "POST" && path_only == "/api/pin" {
                        let form = parse_form_kv(&body);
                        let mid: u64 = form.get("message_id").and_then(|s| s.parse().ok()).unwrap_or(0);
                        let pin = form.get("pin").map(|s| s != "0").unwrap_or(true);
                        let mut st = board.lock().unwrap();
                        match st.set_pin(mid, pin) {
                            Ok(()) => write_resp(&mut stream, "200 OK", "text/plain", "Pinned"),
                            Err(e) => write_resp(&mut stream, "400 Bad Request", "text/plain", &e),
                        }
                    } else if method == "POST" && path_only == "/api/dm" {
                        let form = parse_form_kv(&body);
                        let from = form.get("from").map(|s| s.as_str()).unwrap_or("human");
                        let to = form.get("to").map(|s| s.as_str()).unwrap_or("agent");
                        let msg = form.get("body").map(|s| s.as_str()).unwrap_or("");
                        let mut st = board.lock().unwrap();
                        match st.send_dm(from, to, msg) {
                            Ok(m) => write_resp(&mut stream, "200 OK", "text/plain", &format!("DM #{} in {}", m.id, m.channel)),
                            Err(e) => write_resp(&mut stream, "400 Bad Request", "text/plain", &e),
                        }
                    } else if method == "GET" && path_only == "/api/polls" {
                        let qmap = parse_form_kv(query_str);
                        let ch = qmap.get("channel").map(|s| s.as_str()).unwrap_or("");
                        let st = board.lock().unwrap();
                        let arr: Vec<String> = st
                            .polls
                            .iter()
                            .filter(|p| ch.is_empty() || p.channel == ch)
                            .map(|p| {
                                let opts = p.options.iter().map(|o| format!("\"{}\"", json_esc(o))).collect::<Vec<_>>().join(",");
                                let counts = (0..p.options.len())
                                    .map(|idx| p.votes.get(&idx).map(|v| v.len()).unwrap_or(0).to_string())
                                    .collect::<Vec<_>>()
                                    .join(",");
                                format!(
                                    "{{\"id\":{},\"channel\":\"{}\",\"question\":\"{}\",\"options\":[{opts}],\"counts\":[{counts}]}}",
                                    p.id,
                                    json_esc(&p.channel),
                                    json_esc(&p.question)
                                )
                            })
                            .collect();
                        write_resp(&mut stream, "200 OK", "application/json", &format!("[{}]", arr.join(",")));
                    } else if method == "POST" && path_only == "/api/polls" {
                        let form = parse_form_kv(&body);
                        let act = form.get("action").map(|s| s.as_str()).unwrap_or("create");
                        let mut st = board.lock().unwrap();
                        let res = if act == "vote" {
                            let pid: u64 = form.get("poll_id").and_then(|s| s.parse().ok()).unwrap_or(0);
                            let opt: usize = form.get("option").and_then(|s| s.parse().ok()).unwrap_or(0);
                            let voter = form.get("voter").map(|s| s.as_str()).unwrap_or("human");
                            st.vote_poll(pid, opt, voter).map(|p| format!("Voted on poll #{}", p.id))
                        } else {
                            let ch = form.get("channel").map(|s| s.as_str()).unwrap_or("general");
                            let q = form.get("question").map(|s| s.as_str()).unwrap_or("Poll");
                            let opts: Vec<String> = form
                                .get("options")
                                .map(|s| s.as_str())
                                .unwrap_or("Yes;No")
                                .split(';')
                                .map(|x| x.trim().to_string())
                                .filter(|x| !x.is_empty())
                                .collect();
                            let cr = form.get("creator").map(|s| s.as_str()).unwrap_or("human");
                            st.create_poll(ch, q, &opts, cr).map(|p| format!("Created poll #{}", p.id))
                        };
                        match res {
                            Ok(s) => write_resp(&mut stream, "200 OK", "text/plain", &s),
                            Err(e) => write_resp(&mut stream, "400 Bad Request", "text/plain", &e),
                        }
                    } else if method == "GET" && path_only == "/api/canvas" {
                        let qmap = parse_form_kv(query_str);
                        let ch = qmap.get("channel").map(|s| s.as_str()).unwrap_or("general");
                        let st = board.lock().unwrap();
                        let md = st.canvases.get(ch).cloned().unwrap_or_default();
                        write_resp(&mut stream, "200 OK", "text/plain", &md);
                    } else if method == "POST" && path_only == "/api/canvas" {
                        let form = parse_form_kv(&body);
                        let ch = form.get("channel").map(|s| s.as_str()).unwrap_or("general");
                        let md = form.get("markdown").map(|s| s.as_str()).unwrap_or("");
                        let mut st = board.lock().unwrap();
                        match st.update_canvas(ch, md) {
                            Ok(()) => write_resp(&mut stream, "200 OK", "text/plain", "Canvas updated"),
                            Err(e) => write_resp(&mut stream, "400 Bad Request", "text/plain", &e),
                        }
                    } else if method == "GET" && path_only == "/api/presence" {
                        let st = board.lock().unwrap();
                        let arr: Vec<String> = st
                            .presence
                            .values()
                            .map(|p| {
                                format!(
                                    "{{\"name\":\"{}\",\"status\":\"{}\",\"role\":\"{}\",\"note\":\"{}\"}}",
                                    json_esc(&p.name),
                                    json_esc(&p.status),
                                    json_esc(&p.role),
                                    json_esc(&p.note)
                                )
                            })
                            .collect();
                        write_resp(&mut stream, "200 OK", "application/json", &format!("[{}]", arr.join(",")));
                    } else if method == "POST" && path_only == "/api/presence" {
                        let form = parse_form_kv(&body);
                        let name = form.get("name").map(|s| s.as_str()).unwrap_or("human");
                        let status = form.get("status").map(|s| s.as_str()).unwrap_or("online");
                        let role = form.get("role").map(|s| s.as_str()).unwrap_or("human");
                        let note = form.get("note").map(|s| s.as_str()).unwrap_or("");
                        let mut st = board.lock().unwrap();
                        match st.set_presence(name, status, role, note) {
                            Ok(()) => write_resp(&mut stream, "200 OK", "text/plain", "Presence updated"),
                            Err(e) => write_resp(&mut stream, "400 Bad Request", "text/plain", &e),
                        }
                    } else if method == "GET" && path_only == "/api/automations" {
                        let st = board.lock().unwrap();
                        let arr: Vec<String> = st
                            .automations
                            .iter()
                            .map(|a| {
                                format!(
                                    "{{\"id\":{},\"channel\":\"{}\",\"keyword\":\"{}\",\"assignee\":\"{}\"}}",
                                    a.id,
                                    json_esc(&a.channel),
                                    json_esc(&a.keyword),
                                    json_esc(&a.assignee)
                                )
                            })
                            .collect();
                        write_resp(&mut stream, "200 OK", "application/json", &format!("[{}]", arr.join(",")));
                    } else if method == "POST" && path_only == "/api/automations" {
                        let form = parse_form_kv(&body);
                        let ch = form.get("channel").map(|s| s.as_str()).unwrap_or("*");
                        let kw = form.get("keyword").map(|s| s.as_str()).unwrap_or("urgent");
                        let who = form.get("assignee").map(|s| s.as_str()).unwrap_or("agent-1");
                        let mut st = board.lock().unwrap();
                        match st.add_automation(ch, kw, who) {
                            Ok(a) => write_resp(&mut stream, "200 OK", "text/plain", &format!("Rule #{} created", a.id)),
                            Err(e) => write_resp(&mut stream, "400 Bad Request", "text/plain", &e),
                        }
                    } else if method == "GET" && path_only == "/api/tasks" {
                        let st = board.lock().unwrap();
                        let arr: Vec<String> = st
                            .tasks
                            .iter()
                            .map(|t| {
                                format!(
                                    "{{\"id\":{},\"title\":\"{}\",\"assignee\":\"{}\",\"priority\":\"{}\",\"status\":\"{}\"}}",
                                    t.id,
                                    json_esc(&t.title),
                                    json_esc(&t.assignee),
                                    json_esc(&t.priority),
                                    json_esc(&t.status)
                                )
                            })
                            .collect();
                        write_resp(&mut stream, "200 OK", "application/json", &format!("[{}]", arr.join(",")));
                    } else if method == "POST" && path_only == "/api/tasks" {
                        let form = parse_form_kv(&body);
                        let act = form.get("action").map(|s| s.as_str()).unwrap_or("create");
                        let mut st = board.lock().unwrap();
                        let res = match act {
                            "done" => {
                                let tid: u64 = form.get("task_id").and_then(|s| s.parse().ok()).unwrap_or(0);
                                st.complete_task(tid).map(|t| format!("Task #{} DONE", t.id))
                            }
                            "status" => {
                                let tid: u64 = form.get("task_id").and_then(|s| s.parse().ok()).unwrap_or(0);
                                let s = form.get("status").map(|s| s.as_str()).unwrap_or("IN_PROGRESS");
                                st.set_task_status(tid, s).map(|t| format!("Task #{} {}", t.id, t.status))
                            }
                            "assign" => {
                                let tid: u64 = form.get("task_id").and_then(|s| s.parse().ok()).unwrap_or(0);
                                let who = form.get("assignee").map(|s| s.as_str()).unwrap_or("agent");
                                st.assign_task(tid, who).map(|t| format!("Task #{} -> @{}", t.id, t.assignee))
                            }
                            _ => {
                                let title = form.get("title").map(|s| s.as_str()).unwrap_or("task");
                                let who = form.get("assignee").map(|s| s.as_str()).unwrap_or("agent");
                                let prio = form.get("priority").map(|s| s.as_str()).unwrap_or("MED");
                                let creator = form.get("creator").map(|s| s.as_str()).unwrap_or("human");
                                st.create_task_with_prio(title, who, creator, prio).map(|t| format!("Created task #{}", t.id))
                            }
                        };
                        match res {
                            Ok(s) => write_resp(&mut stream, "200 OK", "text/plain", &s),
                            Err(e) => write_resp(&mut stream, "400 Bad Request", "text/plain", &e),
                        }
                    } else if method == "GET" && path_only == "/api/decisions" {
                        let st = board.lock().unwrap();
                        let arr: Vec<String> = st
                            .decisions
                            .iter()
                            .map(|d| {
                                format!(
                                    "{{\"id\":{},\"title\":\"{}\",\"status\":\"{}\",\"yes\":{},\"quorum\":{},\"has_pqc\":{}}}",
                                    d.id,
                                    json_esc(&d.title),
                                    json_esc(&d.status),
                                    d.yes_voters.len(),
                                    d.quorum,
                                    !d.pq_receipt.is_empty()
                                )
                            })
                            .collect();
                        write_resp(&mut stream, "200 OK", "application/json", &format!("[{}]", arr.join(",")));
                    } else if method == "POST" && path_only == "/api/decisions" {
                        let form = parse_form_kv(&body);
                        let act = form.get("action").map(|s| s.as_str()).unwrap_or("propose");
                        let mut st = board.lock().unwrap();
                        let res = if act == "vote" {
                            let did: u64 = form.get("decision_id").and_then(|s| s.parse().ok()).unwrap_or(0);
                            let voter = form.get("voter").map(|s| s.as_str()).unwrap_or("human");
                            let approve = form.get("vote").map(|s| s.as_str()).unwrap_or("yes") != "no";
                            let seed = form.get("pq_seed").filter(|s| !s.trim().is_empty()).map(|s| s.as_str());
                            st.vote_decision(did, voter, approve, seed)
                                .map(|d| format!("Decision #{} -> {}", d.id, d.status))
                        } else {
                            let title = form.get("title").map(|s| s.as_str()).unwrap_or("proposal");
                            let prop = form.get("proposer").map(|s| s.as_str()).unwrap_or("human");
                            let q: usize = form.get("quorum").and_then(|s| s.parse().ok()).unwrap_or(2);
                            st.propose_decision(title, prop, q)
                                .map(|d| format!("Proposed decision #{}", d.id))
                        };
                        match res {
                            Ok(s) => write_resp(&mut stream, "200 OK", "text/plain", &s),
                            Err(e) => write_resp(&mut stream, "400 Bad Request", "text/plain", &e),
                        }
                    } else if method == "GET" && path_only == "/api/files" {
                        let st = board.lock().unwrap();
                        let arr: Vec<String> = st
                            .files
                            .iter()
                            .map(|f| {
                                format!(
                                    "{{\"name\":\"{}\",\"channel\":\"{}\",\"uploader\":\"{}\",\"bytes\":{},\"sha256\":\"{}\"}}",
                                    json_esc(&f.name),
                                    json_esc(&f.channel),
                                    json_esc(&f.uploader),
                                    f.size_bytes,
                                    json_esc(&f.sha256_hex)
                                )
                            })
                            .collect();
                        write_resp(&mut stream, "200 OK", "application/json", &format!("[{}]", arr.join(",")));
                    } else if method == "POST" && path_only == "/api/files" {
                        let form = parse_form_kv(&body);
                        let ch = form.get("channel").map(|s| s.as_str()).unwrap_or("general");
                        let up = form.get("uploader").map(|s| s.as_str()).unwrap_or("human");
                        let fnm = form.get("filename").map(|s| s.as_str()).unwrap_or("note.txt");
                        let content = form.get("content").map(|s| s.as_str()).unwrap_or("");
                        let mut st = board.lock().unwrap();
                        match st.attach_file(ch, up, fnm, content.as_bytes()) {
                            Ok(f) => write_resp(&mut stream, "200 OK", "text/plain", &format!("Attached {} ({}B)", f.name, f.size_bytes)),
                            Err(e) => write_resp(&mut stream, "400 Bad Request", "text/plain", &e),
                        }
                    } else if method == "GET" && path_only == "/api/files/download" {
                        let qmap = parse_form_kv(query_str);
                        let nm = qmap.get("name").map(|s| s.as_str()).unwrap_or("");
                        let st = board.lock().unwrap();
                        match st.read_attachment(nm) {
                            Ok((safe_nm, bytes)) => {
                                let disp = format!("Content-Disposition: attachment; filename=\"{safe_nm}\"\r\n");
                                write_resp_bytes(&mut stream, "200 OK", "application/octet-stream", &disp, &bytes);
                            }
                            Err(e) => write_resp(&mut stream, "404 Not Found", "text/plain", &e),
                        }
                    } else if method == "GET" && path_only == "/api/notifications" {
                        let qmap = parse_form_kv(query_str);
                        let target = qmap.get("target").map(|s| s.as_str()).unwrap_or("");
                        let st = board.lock().unwrap();
                        let arr: Vec<String> = st
                            .notifications
                            .iter()
                            .filter(|n| target.is_empty() || n.target == target)
                            .map(|n| {
                                format!(
                                    "{{\"id\":{},\"target\":\"{}\",\"read\":{},\"summary\":\"{}\"}}",
                                    n.id,
                                    json_esc(&n.target),
                                    n.read,
                                    json_esc(&n.summary)
                                )
                            })
                            .collect();
                        write_resp(&mut stream, "200 OK", "application/json", &format!("[{}]", arr.join(",")));
                    } else if method == "POST" && path_only == "/api/notifications/ack" {
                        let form = parse_form_kv(&body);
                        let target = form.get("target").map(|s| s.as_str()).unwrap_or("");
                        let mut st = board.lock().unwrap();
                        let _ = st.ack_notifications(target);
                        write_resp(&mut stream, "200 OK", "text/plain", "Acknowledged");
                    } else if method == "GET" && path_only == "/api/search" {
                        let qmap = parse_form_kv(query_str);
                        let q = qmap.get("q").map(|s| s.as_str()).unwrap_or("");
                        let st = board.lock().unwrap();
                        let arr: Vec<String> = st
                            .search(q)
                            .iter()
                            .map(|m| {
                                format!(
                                    "{{\"id\":{},\"channel\":\"{}\",\"sender\":\"{}\",\"body\":\"{}\"}}",
                                    m.id,
                                    json_esc(&m.channel),
                                    json_esc(&m.sender),
                                    json_esc(&m.body)
                                )
                            })
                            .collect();
                        write_resp(&mut stream, "200 OK", "application/json", &format!("[{}]", arr.join(",")));
                    } else if method == "GET" && path_only == "/api/verify" {
                        match crate::board::verify_wal_ledger(&ws_path) {
                            Ok((n, h)) => write_resp(&mut stream, "200 OK", "text/plain", &format!("WAL VALID ({n} ops, head={})", &h[..12])),
                            Err(e) => write_resp(&mut stream, "500 Internal Server Error", "text/plain", &e),
                        }
                    } else if path_only == "/shutdown" {
                        sd.store(true, Ordering::SeqCst);
                        write_resp(&mut stream, "200 OK", "text/plain", "BYE");
                    } else {
                        write_resp(&mut stream, "404 Not Found", "text/plain", "not found");
                    }
                });
            }
            Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                std::thread::sleep(Duration::from_millis(10));
            }
            Err(_) => break,
        }
    }
    Ok(())
}
