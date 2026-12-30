//! KorBoard Concurrent HTTP REST API, Interactive Web UI, and MCP Stdio JSON-RPC 2.0 Server.
//! Pure-Rust std (`TcpListener` + `std::thread::spawn`), zero external dependencies.

use crate::board::{json_esc, BoardState};
use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

// ============================================================================
// Form / Minimal JSON Utilities
// ============================================================================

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
            "{{\"jsonrpc\":\"2.0\",\"id\":{id_val},\"result\":{{\"protocolVersion\":\"2024-11-05\",\"serverInfo\":{{\"name\":\"korboard\",\"version\":\"0.1.0\"}},\"capabilities\":{{\"tools\":{{}}}}}}}}"
        )),
        "tools/list" => Some(format!(
            "{{\"jsonrpc\":\"2.0\",\"id\":{id_val},\"result\":{{\"tools\":[{{\"name\":\"list_channels\"}},{{\"name\":\"read_channel\"}},{{\"name\":\"post_message\"}},{{\"name\":\"send_dm\"}},{{\"name\":\"list_tasks\"}},{{\"name\":\"create_task\"}},{{\"name\":\"complete_task\"}},{{\"name\":\"propose_decision\"}},{{\"name\":\"vote_decision\"}},{{\"name\":\"read_notifications\"}}]}}}}"
        )),
        "tools/call" => {
            let tname = extract_json_str(t, "name");
            let mut st = board.lock().unwrap();
            let text = match tname.as_str() {
                "list_channels" => st
                    .channels
                    .keys()
                    .cloned()
                    .collect::<Vec<_>>()
                    .join(", "),
                "read_channel" => {
                    let ch = extract_json_str(t, "channel");
                    let eff = if ch.is_empty() { "general" } else { ch.as_str() };
                    st.messages
                        .iter()
                        .filter(|m| m.channel == eff)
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
                    .map(|tk| format!("#{} [{}] {} (@{})", tk.id, tk.status, tk.title, tk.assignee))
                    .collect::<Vec<_>>()
                    .join("\n"),
                "create_task" => {
                    let title = extract_json_str(t, "title");
                    let assignee = extract_json_str(t, "assignee");
                    let creator = extract_json_str(t, "creator");
                    match st.create_task(&title, &assignee, if creator.is_empty() { "agent" } else { &creator }) {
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
// Interactive Multi-Pane Slack/Msgboard Web UI + HTTP API
// ============================================================================

fn render_ui_html() -> String {
    let mut h = String::from(
        "<!doctype html><html><head><meta charset=\"utf-8\"><title>KorBoard — Human + AI Agent Collaboration</title><style>\n\
*{box-sizing:border-box}body{margin:0;height:100vh;display:flex;font-family:system-ui,-apple-system,sans-serif;background:#0b1120;color:#e2e8f0;overflow:hidden}\n\
aside{width:260px;background:#111827;border-right:1px solid #1f2937;display:flex;flex-direction:column}\n\
.brand{padding:12px 14px;border-bottom:1px solid #1f2937;display:flex;justify-content:space-between;align-items:center}\n\
.brand b{font-size:15px;color:#38bdf8}.badge{font-size:11px;background:#0f172a;border:1px solid #334155;padding:2px 7px;border-radius:99px;color:#94a3b8}\n\
.nav{padding:8px;display:flex;flex-direction:column;gap:4px;overflow-y:auto;flex:1}\n\
.sec{font-size:11px;color:#64748b;text-transform:uppercase;margin:8px 4px 2px}\n\
.item{padding:6px 10px;border-radius:6px;cursor:pointer;font-size:13px;display:flex;justify-content:space-between}\n\
.item:hover,.item.active{background:#1e293b;color:#f8fafc}\n\
main{flex:1;display:flex;flex-direction:column;min-width:0}\n\
header{padding:10px 14px;border-bottom:1px solid #1f2937;background:#111827;display:flex;justify-content:space-between;align-items:center;gap:8px}\n\
input,select,textarea,button{background:#0f172a;color:#e2e8f0;border:1px solid #334155;border-radius:6px;padding:6px 9px;font-size:12px}\n\
button{cursor:pointer;font-weight:600}button.primary{background:#0284c7;border-color:#0284c7;color:#fff}\n\
.feed{flex:1;padding:14px;overflow-y:auto;display:flex;flex-direction:column;gap:8px}\n\
.card{background:#111827;border:1px solid #1f2937;border-radius:8px;padding:10px 12px;display:flex;flex-direction:column;gap:4px}\n\
.card-head{display:flex;justify-content:space-between;font-size:12px;color:#94a3b8}\n\
.warn{color:#f87171;font-weight:700;margin-left:6px}.ok{color:#34d399;font-weight:700}\n\
.compose{padding:10px 14px;border-top:1px solid #1f2937;background:#111827;display:flex;gap:8px;align-items:center}\n\
.row{display:flex;gap:6px;align-items:center;flex-wrap:wrap}\n\
</style></head><body>\n",
    );
    h.push_str(
        "<aside><div class=\"brand\"><b>KorBoard</b><span class=\"badge\">WAL + PQC</span></div>\n\
<div class=\"nav\"><div class=\"sec\">Views</div>\n\
<div class=\"item active\" id=\"v-msg\">Messages</div><div class=\"item\" id=\"v-tasks\">Tasks</div>\n\
<div class=\"item\" id=\"v-decs\">Decisions (ML-DSA-65)</div><div class=\"item\" id=\"v-files\">Files</div>\n\
<div class=\"item\" id=\"v-notif\">Notifications</div>\n\
<div class=\"sec\">Channels &amp; DMs</div><div id=\"ch-list\"></div>\n\
<div class=\"row\" style=\"padding:6px 2px\"><input id=\"new-ch\" placeholder=\"#new-channel\" style=\"flex:1;min-width:90px\"/><button type=\"button\" id=\"btn-new-ch\">+</button></div></div></aside>\n",
    );
    h.push_str(
        "<main><header><b id=\"hdr-title\">#general</b><div class=\"row\">\n\
<input id=\"search\" placeholder=\"Search messages...\"/><button type=\"button\" id=\"btn-search\">Search</button>\n\
<button type=\"button\" id=\"btn-verify\">Verify WAL</button><span class=\"badge\" id=\"status\">Ready</span></div></header>\n\
<div id=\"feed\" class=\"feed\"></div>\n\
<div id=\"compose-msg\" class=\"compose\"><input id=\"sender\" value=\"human\" style=\"width:100px\" placeholder=\"sender\"/>\n\
<input id=\"thread-id\" placeholder=\"thread\" style=\"width:65px\"/><input id=\"msg-body\" placeholder=\"Message @agent or human... (secrets auto-scrubbed)\" style=\"flex:1\"/>\n\
<button type=\"button\" id=\"btn-send\" class=\"primary\">Send</button></div>\n\
<div id=\"compose-task\" class=\"compose\" style=\"display:none\"><input id=\"t-title\" placeholder=\"Task title...\" style=\"flex:1\"/><input id=\"t-who\" value=\"agent-1\" style=\"width:110px\"/><button type=\"button\" id=\"btn-task-add\" class=\"primary\">Add Task</button></div>\n\
<div id=\"compose-dec\" class=\"compose\" style=\"display:none\"><input id=\"d-title\" placeholder=\"Decision proposal...\" style=\"flex:1\"/><input id=\"d-quorum\" value=\"2\" style=\"width:60px\"/><input id=\"d-seed\" placeholder=\"PQ Seed\" style=\"width:110px\"/><button type=\"button\" id=\"btn-dec-add\" class=\"primary\">Propose</button></div>\n\
<div id=\"compose-file\" class=\"compose\" style=\"display:none\"><input id=\"f-name\" placeholder=\"note.txt\" style=\"width:140px\"/><input id=\"f-body\" placeholder=\"File contents...\" style=\"flex:1\"/><button type=\"button\" id=\"btn-file-add\" class=\"primary\">Attach</button></div></main>\n",
    );
    h.push_str(
        "<script>\n\
var curCh='general',curView='msg';function q(id){return document.getElementById(id);}\n\
function enc(o){return Object.keys(o).map(function(k){return encodeURIComponent(k)+'='+encodeURIComponent(o[k]||'');}).join('&');}\n\
function post(u,o,cb){fetch(u,{method:'POST',headers:{'Content-Type':'application/x-www-form-urlencoded'},body:enc(o)}).then(function(r){return r.text();}).then(cb);}\n\
function setView(v){curView=v;['msg','tasks','decs','files','notif'].forEach(function(k){q('v-'+k).classList.toggle('active',k===v);});q('compose-msg').style.display=v==='msg'?'flex':'none';q('compose-task').style.display=v==='tasks'?'flex':'none';q('compose-dec').style.display=v==='decs'?'flex':'none';q('compose-file').style.display=v==='files'?'flex':'none';loadFeed();}\n\
['msg','tasks','decs','files','notif'].forEach(function(k){q('v-'+k).onclick=function(){setView(k);};});\n\
function loadChannels(){fetch('/api/channels').then(function(r){return r.json();}).then(function(d){var box=q('ch-list');box.replaceChildren();d.forEach(function(c){var el=document.createElement('div');el.className='item'+(c.name===curCh?' active':'');el.textContent=(c.name.indexOf('dm:')===0?'@ ':'# ')+c.name;el.onclick=function(){curCh=c.name;q('hdr-title').textContent='#'+curCh;setView('msg');loadChannels();};box.appendChild(el);});});}\n\
function addCard(headTxt,bodyTxt,btn){var c=document.createElement('div');c.className='card';var hd=document.createElement('div');hd.className='card-head';hd.textContent=headTxt;var bd=document.createElement('div');bd.textContent=bodyTxt;c.appendChild(hd);c.appendChild(bd);if(btn)c.appendChild(btn);q('feed').appendChild(c);}\n\
function loadFeed(){var f=q('feed');f.replaceChildren();if(curView==='msg'){fetch('/api/messages?channel='+encodeURIComponent(curCh)).then(function(r){return r.json();}).then(function(d){d.forEach(function(m){var b=document.createElement('button');b.textContent='Reply #'+m.id;b.onclick=function(){q('thread-id').value=String(m.id);};addCard('#'+m.id+' '+m.sender+(m.thread_id?' (reply #'+m.thread_id+')':'')+(m.flagged?' [INJECTION_GUARD]':''),m.body,b);});});}else if(curView==='tasks'){fetch('/api/tasks').then(function(r){return r.json();}).then(function(d){d.forEach(function(t){var b=document.createElement('button');b.textContent=t.status==='DONE'?'Completed':'Mark Done';b.onclick=function(){post('/api/tasks',{action:'done',task_id:String(t.id)},function(){loadFeed();});};addCard('Task #'+t.id+' ['+t.status+'] @'+t.assignee,t.title,b);});});}else if(curView==='decs'){fetch('/api/decisions').then(function(r){return r.json();}).then(function(d){d.forEach(function(x){var b=document.createElement('button');b.textContent='Approve';b.onclick=function(){post('/api/decisions',{action:'vote',decision_id:String(x.id),voter:q('sender').value,vote:'yes',pq_seed:q('d-seed').value},function(){loadFeed();});};addCard('Decision #'+x.id+' ['+x.status+'] '+x.yes+'/'+x.quorum,x.title+(x.has_pqc?' | FIPS204-SIGNED':''),b);});});}else if(curView==='files'){fetch('/api/files').then(function(r){return r.json();}).then(function(d){d.forEach(function(x){addCard(x.name+' ('+x.bytes+'B)','sha256:'+x.sha256.slice(0,16)+' | #'+x.channel+' by '+x.uploader);});});}else if(curView==='notif'){fetch('/api/notifications').then(function(r){return r.json();}).then(function(d){d.forEach(function(x){addCard((x.read?'[READ] ':'[UNREAD] ')+'@'+x.target,x.summary);});});}}\n\
q('btn-new-ch').onclick=function(){var n=q('new-ch').value.trim();if(!n)return;post('/api/channels',{name:n},function(){curCh=n;q('new-ch').value='';q('hdr-title').textContent='#'+curCh;loadChannels();setView('msg');});};\n\
q('btn-send').onclick=function(){post('/api/post',{channel:curCh,thread_id:q('thread-id').value||'0',sender:q('sender').value,body:q('msg-body').value},function(t){q('msg-body').value='';q('thread-id').value='';q('status').textContent=t;loadFeed();});};\n\
q('btn-task-add').onclick=function(){post('/api/tasks',{action:'create',title:q('t-title').value,assignee:q('t-who').value,creator:q('sender').value},function(){q('t-title').value='';loadFeed();});};\n\
q('btn-dec-add').onclick=function(){post('/api/decisions',{action:'propose',title:q('d-title').value,proposer:q('sender').value,quorum:q('d-quorum').value},function(){q('d-title').value='';loadFeed();});};\n\
q('btn-file-add').onclick=function(){post('/api/files',{channel:curCh,uploader:q('sender').value,filename:q('f-name').value,content:q('f-body').value},function(t){q('f-name').value='';q('f-body').value='';q('status').textContent=t;loadFeed();});};\n\
q('btn-verify').onclick=function(){fetch('/api/verify').then(function(r){return r.text();}).then(function(t){q('status').textContent=t;});};\n\
q('btn-search').onclick=function(){fetch('/api/search?q='+encodeURIComponent(q('search').value)).then(function(r){return r.json();}).then(function(d){var f=q('feed');f.replaceChildren();d.forEach(function(m){addCard('#'+m.id+' in #'+m.channel+' by '+m.sender,m.body);});});};\n\
loadChannels();loadFeed();\n\
</script></body></html>",
    );
    h
}

fn write_resp(stream: &mut TcpStream, status: &str, ctype: &str, body: &str) {
    let raw = format!(
        "HTTP/1.1 {status}\r\nContent-Type: {ctype}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
        body.len(),
        body
    );
    let _ = stream.write_all(raw.as_bytes());
    let _ = stream.flush();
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
                                clen = v.trim().parse().unwrap_or(0).min(2 * 1024 * 1024);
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
                    } else if method == "GET" && path_only == "/api/channels" {
                        let st = board.lock().unwrap();
                        let arr: Vec<String> = st
                            .channels
                            .values()
                            .map(|c| format!("{{\"name\":\"{}\",\"topic\":\"{}\"}}", json_esc(&c.name), json_esc(&c.topic)))
                            .collect();
                        write_resp(&mut stream, "200 OK", "application/json", &format!("[{}]", arr.join(",")));
                    } else if method == "POST" && path_only == "/api/channels" {
                        let form = parse_form_kv(&body);
                        let name = form.get("name").map(|s| s.as_str()).unwrap_or("general");
                        let topic = form.get("topic").map(|s| s.as_str()).unwrap_or("Shared channel");
                        let mut st = board.lock().unwrap();
                        match st.ensure_channel(name, topic, 0) {
                            Ok(ch) => write_resp(&mut stream, "200 OK", "text/plain", &format!("Channel #{ch} ready")),
                            Err(e) => write_resp(&mut stream, "400 Bad Request", "text/plain", &e),
                        }
                    } else if method == "GET" && path_only == "/api/messages" {
                        let qmap = parse_form_kv(query_str);
                        let ch = qmap.get("channel").map(|s| s.as_str()).unwrap_or("general");
                        let st = board.lock().unwrap();
                        let arr: Vec<String> = st
                            .messages
                            .iter()
                            .filter(|m| m.channel == ch)
                            .map(|m| {
                                format!(
                                    "{{\"id\":{},\"channel\":\"{}\",\"thread_id\":{},\"sender\":\"{}\",\"flagged\":{},\"body\":\"{}\"}}",
                                    m.id,
                                    json_esc(&m.channel),
                                    m.thread_id,
                                    json_esc(&m.sender),
                                    m.flagged_injection,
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
                    } else if method == "GET" && path_only == "/api/tasks" {
                        let st = board.lock().unwrap();
                        let arr: Vec<String> = st
                            .tasks
                            .iter()
                            .map(|t| {
                                format!(
                                    "{{\"id\":{},\"title\":\"{}\",\"assignee\":\"{}\",\"status\":\"{}\"}}",
                                    t.id,
                                    json_esc(&t.title),
                                    json_esc(&t.assignee),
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
                            "assign" => {
                                let tid: u64 = form.get("task_id").and_then(|s| s.parse().ok()).unwrap_or(0);
                                let who = form.get("assignee").map(|s| s.as_str()).unwrap_or("agent");
                                st.assign_task(tid, who).map(|t| format!("Task #{} -> @{}", t.id, t.assignee))
                            }
                            _ => {
                                let title = form.get("title").map(|s| s.as_str()).unwrap_or("task");
                                let who = form.get("assignee").map(|s| s.as_str()).unwrap_or("agent");
                                let creator = form.get("creator").map(|s| s.as_str()).unwrap_or("human");
                                st.create_task(title, who, creator).map(|t| format!("Created task #{}", t.id))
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
