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
    let mut h = String::from(
        "<!doctype html><html><head><meta charset=\"utf-8\"><title>KorBoard — Human + AI Agent Hub</title><style>\n\
:root{--bg:#090d16;--rail:#06090f;--side:#0f1624;--panel:#131c2e;--brd:#1e293b;--fg:#e2e8f0;--mut:#94a3b8;--acc:#38bdf8;--acc2:#6366f1;--ok:#34d399;--warn:#f59e0b;--err:#f87171}\n\
body.light{--bg:#f8fafc;--rail:#e2e8f0;--side:#f1f5f9;--panel:#ffffff;--brd:#cbd5e1;--fg:#0f172a;--mut:#475569;--acc:#0284c7;--acc2:#4f46e5}\n\
*{box-sizing:border-box}body{margin:0;height:100vh;display:flex;font-family:Inter,system-ui,-apple-system,sans-serif;background:var(--bg);color:var(--fg);overflow:hidden}\n\
.rail{width:58px;background:var(--rail);border-right:1px solid var(--brd);display:flex;flex-direction:column;align-items:center;padding:10px 0;gap:10px}\n\
.rail-btn{width:38px;height:38px;border-radius:10px;border:1px solid var(--brd);background:var(--panel);color:var(--fg);display:flex;align-items:center;justify-content:center;cursor:pointer;font-weight:700;font-size:13px}\n\
.rail-btn.active,.rail-btn:hover{border-color:var(--acc);background:rgba(56,189,248,0.16);color:var(--acc)}\n\
aside{width:255px;background:var(--side);border-right:1px solid var(--brd);display:flex;flex-direction:column}\n\
.ws-head{padding:12px 14px;border-bottom:1px solid var(--brd);display:flex;justify-content:space-between;align-items:center}\n\
.ws-head b{font-size:15px;letter-spacing:-0.3px}.pill{font-size:10px;padding:2px 7px;border-radius:99px;border:1px solid var(--brd);background:var(--panel);color:var(--ok);font-weight:700}\n\
.nav{padding:8px;overflow-y:auto;flex:1;display:flex;flex-direction:column;gap:2px}\n\
.sec{font-size:10px;font-weight:700;letter-spacing:0.6px;text-transform:uppercase;color:var(--mut);margin:10px 6px 4px}\n\
.ch-row{padding:6px 9px;border-radius:7px;cursor:pointer;font-size:13px;display:flex;justify-content:space-between;align-items:center}\n\
.ch-row:hover,.ch-row.active{background:rgba(56,189,248,0.14);color:var(--acc)}\n\
.dot{width:8px;height:8px;border-radius:50%;display:inline-block;margin-right:6px}\n\
.dot.online{background:var(--ok)}.dot.thinking{background:var(--acc2)}.dot.busy{background:var(--err)}.dot.away{background:var(--warn)}\n\
main{flex:1;display:flex;flex-direction:column;min-width:0}\n\
header{padding:10px 16px;border-bottom:1px solid var(--brd);background:var(--side);display:flex;justify-content:space-between;align-items:center;gap:8px}\n\
.row{display:flex;gap:6px;align-items:center;flex-wrap:wrap}\n\
input,select,textarea,button{background:var(--panel);color:var(--fg);border:1px solid var(--brd);border-radius:7px;padding:6px 9px;font-size:12px}\n\
button{cursor:pointer;font-weight:600}button.primary{background:linear-gradient(135deg,#0284c7,#4f46e5);border:none;color:#fff}\n\
button.primary:hover{filter:brightness(1.1)}button:hover{border-color:var(--acc)}\n\
.body-wrap{flex:1;display:flex;min-height:0}\n\
.center{flex:1;display:flex;flex-direction:column;min-width:0}\n\
.feed{flex:1;padding:14px 18px;overflow-y:auto;display:flex;flex-direction:column;gap:9px}\n\
.msg{background:var(--panel);border:1px solid var(--brd);border-radius:10px;padding:10px 13px;display:flex;flex-direction:column;gap:6px;transition:border-color 0.15s}\n\
.msg:hover{border-color:var(--acc)}.msg.pinned{border-left:3px solid var(--warn)}\n\
.msg-top{display:flex;justify-content:space-between;align-items:center;font-size:12px}\n\
.avatar{width:24px;height:24px;border-radius:6px;background:linear-gradient(135deg,#0ea5e9,#6366f1);color:#fff;font-weight:700;font-size:11px;display:inline-flex;align-items:center;justify-content:center;margin-right:7px}\n\
.msg-actions{display:flex;gap:4px;opacity:0.75}.msg:hover .msg-actions{opacity:1}\n\
.msg-actions button{padding:2px 6px;font-size:11px}\n\
.msg-body{font-size:13.5px;line-height:1.45;white-space:pre-wrap;word-break:break-word}\n\
.codeblock{background:#020617;color:#e2e8f0;padding:8px 10px;border-radius:6px;font-family:ui-monospace,Menlo,monospace;font-size:12px;margin-top:4px;border:1px solid var(--brd)}\n\
.reacts{display:flex;gap:5px;flex-wrap:wrap}\n\
.rchip{font-size:11px;padding:2px 7px;border-radius:99px;background:rgba(56,189,248,0.1);border:1px solid var(--brd);cursor:pointer}\n\
.compose{padding:10px 16px;border-top:1px solid var(--brd);background:var(--side);display:flex;flex-direction:column;gap:6px}\n\
.drawer{width:340px;border-left:1px solid var(--brd);background:var(--side);display:none;flex-direction:column}\n\
.drawer.open{display:flex}.drawer-head{padding:10px 14px;border-bottom:1px solid var(--brd);display:flex;justify-content:space-between;align-items:center}\n\
.kanban{display:grid;grid-template-columns:repeat(3,1fr);gap:10px;flex:1;overflow-y:auto}\n\
.kcol{background:var(--side);border:1px solid var(--brd);border-radius:10px;padding:10px;display:flex;flex-direction:column;gap:8px}\n\
.poll-bar{height:8px;border-radius:99px;background:rgba(56,189,248,0.2);overflow:hidden;margin:4px 0}\n\
.poll-fill{height:100%;background:var(--acc)}\n\
.modal{position:fixed;inset:0;background:rgba(0,0,0,0.55);display:none;align-items:center;justify-content:center;z-index:50}\n\
.modal.open{display:flex}.mbox{width:460px;background:var(--panel);border:1px solid var(--brd);border-radius:12px;padding:14px;display:flex;flex-direction:column;gap:8px}\n\
</style></head><body>\n",
    );
    h.push_str(
        "<div class=\"rail\">\n\
<div class=\"rail-btn active\" id=\"rb-chat\" title=\"Channels & DMs\">KB</div>\n\
<div class=\"rail-btn\" id=\"rb-tasks\" title=\"Kanban Tasks\">TK</div>\n\
<div class=\"rail-btn\" id=\"rb-decs\" title=\"PQC Decisions\">PQ</div>\n\
<div class=\"rail-btn\" id=\"rb-polls\" title=\"Polls\">PL</div>\n\
<div class=\"rail-btn\" id=\"rb-files\" title=\"Shared Files\">FL</div>\n\
<div class=\"rail-btn\" id=\"rb-auto\" title=\"Workflow Automations\">WF</div>\n\
<div class=\"rail-btn\" id=\"rb-notif\" title=\"Notifications\">NT</div>\n\
<div style=\"flex:1\"></div>\n\
<div class=\"rail-btn\" id=\"btn-cmdk\" title=\"Quick Switcher (Ctrl+K)\">K</div>\n\
<div class=\"rail-btn\" id=\"btn-theme\" title=\"Toggle Dark/Light\">Th</div></div>\n",
    );
    h.push_str(
        "<aside><div class=\"ws-head\"><b>KorBoard</b><span class=\"pill\" id=\"sse-pill\">LIVE SSE</span></div>\n\
<div class=\"nav\"><div class=\"sec\">Channels</div><div id=\"ch-list\"></div>\n\
<div class=\"row\" style=\"padding:4px\"><input id=\"new-ch\" placeholder=\"channel\" style=\"flex:1;min-width:75px\"/><select id=\"new-priv\"><option value=\"0\">Pub</option><option value=\"1\">Priv</option></select><button type=\"button\" id=\"btn-new-ch\">+</button></div>\n\
<div class=\"sec\">Direct Messages</div><div id=\"dm-list\"></div>\n\
<div class=\"row\" style=\"padding:4px\"><input id=\"dm-to\" placeholder=\"@user/agent\" style=\"flex:1;min-width:85px\"/><button type=\"button\" id=\"btn-new-dm\">DM</button></div>\n\
<div class=\"sec\">Online Presence</div><div id=\"pres-list\"></div></div></aside>\n",
    );
    h.push_str(
        "<main><header><div class=\"row\"><b id=\"hdr-title\">#general</b><span class=\"pill\" id=\"hdr-topic\">Workspace</span></div>\n\
<div class=\"row\"><input id=\"search\" placeholder=\"Search... (Ctrl+K)\"/><button type=\"button\" id=\"btn-search\">Find</button>\n\
<button type=\"button\" id=\"btn-pinned\">Pinned</button><button type=\"button\" id=\"btn-canvas\">Canvas</button>\n\
<button type=\"button\" id=\"btn-verify\">Verify WAL</button></div></header>\n\
<div class=\"body-wrap\"><div class=\"center\"><div id=\"feed\" class=\"feed\"></div>\n\
<div id=\"compose-msg\" class=\"compose\"><div class=\"row\">\n\
<select id=\"sender\"><option value=\"human\">human</option><option value=\"agent-1\">@agent-1</option><option value=\"alice\">alice</option><option value=\"bob\">bob</option></select>\n\
<select id=\"my-status\"><option value=\"online\">online</option><option value=\"thinking\">thinking</option><option value=\"busy\">busy</option><option value=\"away\">away</option></select>\n\
<span class=\"pill\" id=\"slash-hint\">Slash: /task title @who | /poll Q | A | B | /status busy</span></div>\n\
<div class=\"row\"><input id=\"msg-body\" placeholder=\"Message #general (Shift+Enter or click Send; secrets auto-scrubbed)\" style=\"flex:1\"/>\n\
<button type=\"button\" id=\"btn-send\" class=\"primary\">Send</button></div></div>\n\
<div id=\"compose-task\" class=\"compose\" style=\"display:none\"><div class=\"row\"><input id=\"t-title\" placeholder=\"New task title...\" style=\"flex:1\"/><input id=\"t-who\" value=\"agent-1\" style=\"width:100px\"/><select id=\"t-prio\"><option>MED</option><option>HIGH</option><option>CRITICAL</option><option>LOW</option></select><button type=\"button\" id=\"btn-task-add\" class=\"primary\">Add Task</button></div></div>\n\
<div id=\"compose-dec\" class=\"compose\" style=\"display:none\"><div class=\"row\"><input id=\"d-title\" placeholder=\"Decision proposal...\" style=\"flex:1\"/><input id=\"d-quorum\" value=\"2\" style=\"width:55px\"/><input id=\"d-seed\" value=\"korboard-pqc-seed\" placeholder=\"FIPS 204 Seed\" style=\"width:140px\"/><button type=\"button\" id=\"btn-dec-add\" class=\"primary\">Propose</button></div></div>\n\
<div id=\"compose-poll\" class=\"compose\" style=\"display:none\"><div class=\"row\"><input id=\"p-q\" placeholder=\"Poll question?\" style=\"flex:1\"/><input id=\"p-opts\" placeholder=\"Option A; Option B; Option C\" style=\"flex:1\"/><button type=\"button\" id=\"btn-poll-add\" class=\"primary\">Launch Poll</button></div></div>\n\
<div id=\"compose-file\" class=\"compose\" style=\"display:none\"><div class=\"row\"><input id=\"f-name\" placeholder=\"design.md\" style=\"width:130px\"/><input id=\"f-body\" placeholder=\"Content to upload...\" style=\"flex:1\"/><button type=\"button\" id=\"btn-file-add\" class=\"primary\">Upload</button></div></div>\n\
<div id=\"compose-auto\" class=\"compose\" style=\"display:none\"><div class=\"row\"><input id=\"a-kw\" placeholder=\"When msg contains keyword (e.g. urgent)\" style=\"flex:1\"/><input id=\"a-who\" value=\"agent-1\" style=\"width:110px\"/><button type=\"button\" id=\"btn-auto-add\" class=\"primary\">Add Rule</button></div></div>\n\
</div>\n\
<div id=\"drawer\" class=\"drawer\"><div class=\"drawer-head\"><b id=\"drw-title\">Thread</b><button type=\"button\" id=\"btn-drw-close\">x</button></div>\n\
<div id=\"drw-body\" class=\"feed\"></div>\n\
<div id=\"drw-thread-ctl\" class=\"compose\"><div class=\"row\"><input id=\"th-msg\" placeholder=\"Reply in thread...\" style=\"flex:1\"/><button type=\"button\" id=\"btn-th-send\" class=\"primary\">Reply</button></div></div>\n\
<div id=\"drw-canvas-ctl\" class=\"compose\" style=\"display:none\"><textarea id=\"cv-md\" rows=\"8\" style=\"width:100%\"></textarea><button type=\"button\" id=\"btn-cv-save\" class=\"primary\">Save Canvas</button></div></div></div></main>\n\
<div id=\"cmdk\" class=\"modal\"><div class=\"mbox\"><b>Quick Switcher (Ctrl+K)</b><input id=\"cmdk-in\" placeholder=\"Type channel or message...\"/><div id=\"cmdk-res\"></div><button type=\"button\" id=\"btn-cmdk-close\">Close</button></div></div>\n",
    );
    h.push_str(
        "<script>\n\
var curCh='general',curView='chat',curThread=0,showPinned=false,allChs=[],es=null;\n\
function q(id){return document.getElementById(id);}\n\
function enc(o){return Object.keys(o).map(function(k){return encodeURIComponent(k)+'='+encodeURIComponent(o[k]||'');}).join('&');}\n\
function post(u,o,cb){fetch(u,{method:'POST',headers:{'Content-Type':'application/x-www-form-urlencoded'},body:enc(o)}).then(function(r){return r.text();}).then(cb);}\n\
function el(tag,cls,txt){var x=document.createElement(tag);if(cls)x.className=cls;if(txt!==undefined)x.textContent=txt;return x;}\n\
function setView(v){curView=v;['chat','tasks','decs','polls','files','auto','notif'].forEach(function(k){q('rb-'+k).classList.toggle('active',k===v);});q('compose-msg').style.display=v==='chat'?'flex':'none';q('compose-task').style.display=v==='tasks'?'flex':'none';q('compose-dec').style.display=v==='decs'?'flex':'none';q('compose-poll').style.display=v==='polls'?'flex':'none';q('compose-file').style.display=v==='files'?'flex':'none';q('compose-auto').style.display=v==='auto'?'flex':'none';loadFeed();}\n\
['chat','tasks','decs','polls','files','auto','notif'].forEach(function(k){q('rb-'+k).onclick=function(){setView(k);};});\n\
q('btn-theme').onclick=function(){document.body.classList.toggle('light');};\n\
q('btn-drw-close').onclick=function(){q('drawer').classList.remove('open');curThread=0;};\n\
function openThread(mid){curThread=mid;q('drw-title').textContent='Thread #'+mid;q('drw-thread-ctl').style.display='flex';q('drw-canvas-ctl').style.display='none';q('drawer').classList.add('open');loadThread();}\n\
function loadThread(){if(!curThread)return;fetch('/api/messages?channel='+encodeURIComponent(curCh)+'&thread='+curThread).then(function(r){return r.json();}).then(function(d){var b=q('drw-body');b.replaceChildren();d.forEach(function(m){b.appendChild(renderMsgCard(m,false));});});}\n\
function openCanvas(){q('drw-title').textContent='#'+curCh+' Canvas';q('drw-thread-ctl').style.display='none';q('drw-canvas-ctl').style.display='flex';q('drawer').classList.add('open');q('drw-body').replaceChildren();fetch('/api/canvas?channel='+encodeURIComponent(curCh)).then(function(r){return r.text();}).then(function(t){q('cv-md').value=t;q('drw-body').appendChild(el('div','msg-body',t||'(empty channel canvas)'));});}\n\
q('btn-canvas').onclick=openCanvas;\n\
q('btn-cv-save').onclick=function(){post('/api/canvas',{channel:curCh,markdown:q('cv-md').value},function(){openCanvas();});};\n\
function renderMsgCard(m,allowThread){var c=el('div','msg'+(m.pinned?' pinned':''));var top=el('div','msg-top');var left=el('div','row');left.appendChild(el('span','avatar',m.sender.slice(0,2).toUpperCase()));left.appendChild(el('strong','',m.sender));if(m.pinned)left.appendChild(el('span','pill','PINNED'));if(m.flagged)left.appendChild(el('span','pill','INJECTION_GUARD'));if(m.edited)left.appendChild(el('small','','(edited)'));var acts=el('div','msg-actions');if(allowThread){var rb=el('button','','Thread');rb.onclick=function(){openThread(m.id);};acts.appendChild(rb);}['rocket','thumbsup','eyes'].forEach(function(em){var eb=el('button','',em==='rocket'?'+Rocket':em==='thumbsup'?'+1':'+Look');eb.onclick=function(){post('/api/react',{message_id:String(m.id),emoji:em,user:q('sender').value},function(){loadFeed();loadThread();});};acts.appendChild(eb);});var pb=el('button','',m.pinned?'Unpin':'Pin');pb.onclick=function(){post('/api/pin',{message_id:String(m.id),pin:m.pinned?'0':'1'},function(){loadFeed();});};acts.appendChild(pb);var eb2=el('button','','Edit');eb2.onclick=function(){var nb=prompt('Edit message',m.body);if(nb!==null)post('/api/message/edit',{message_id:String(m.id),body:nb},function(){loadFeed();});};acts.appendChild(eb2);var db=el('button','','Del');db.onclick=function(){post('/api/message/delete',{message_id:String(m.id)},function(){loadFeed();});};acts.appendChild(db);top.appendChild(left);top.appendChild(acts);c.appendChild(top);if(m.body.indexOf('```')>=0){var parts=m.body.split('```');parts.forEach(function(pt,idx){c.appendChild(el('div',idx%2===1?'codeblock':'msg-body',pt.trim()));});}else{c.appendChild(el('div','msg-body',m.body));}if(m.reactions&&m.reactions.length){var rr=el('div','reacts');m.reactions.forEach(function(rx){var ch=el('span','rchip',rx.emoji+' '+rx.count);ch.onclick=function(){post('/api/react',{message_id:String(m.id),emoji:rx.emoji,user:q('sender').value},function(){loadFeed();});};rr.appendChild(ch);});c.appendChild(rr);}return c;}\n\
function loadChannels(){fetch('/api/channels').then(function(r){return r.json();}).then(function(d){allChs=d||[];var cl=q('ch-list'),dl=q('dm-list');cl.replaceChildren();dl.replaceChildren();allChs.forEach(function(c){var isDm=c.name.indexOf('dm:')===0;var row=el('div','ch-row'+(c.name===curCh?' active':''),(isDm?'@ ':c.is_private?'[Lock] ':'# ')+c.name+(c.starred?' *':''));row.onclick=function(){curCh=c.name;q('hdr-title').textContent=(isDm?'':'#')+curCh;q('hdr-topic').textContent=c.topic||'Channel';setView('chat');loadChannels();};(isDm?dl:cl).appendChild(row);});});}\n\
function loadPresence(){fetch('/api/presence').then(function(r){return r.json();}).then(function(d){var pl=q('pres-list');pl.replaceChildren();d.forEach(function(p){var row=el('div','ch-row');var lf=el('span');lf.appendChild(el('span','dot '+p.status));lf.appendChild(document.createTextNode(p.name));row.appendChild(lf);row.appendChild(el('small','',p.status));pl.appendChild(row);});});}\n\
function loadFeed(){var f=q('feed');f.replaceChildren();if(curView==='chat'){fetch('/api/messages?channel='+encodeURIComponent(curCh)).then(function(r){return r.json();}).then(function(d){d.filter(function(m){return !m.deleted&&(!showPinned||m.pinned)&&m.thread_id===0;}).forEach(function(m){f.appendChild(renderMsgCard(m,true));});});}else if(curView==='tasks'){fetch('/api/tasks').then(function(r){return r.json();}).then(function(d){var kb=el('div','kanban');['OPEN','IN_PROGRESS','DONE'].forEach(function(st){var col=el('div','kcol');col.appendChild(el('b','',st));d.filter(function(t){return t.status===st;}).forEach(function(t){var card=el('div','msg');card.appendChild(el('b','','#'+t.id+' ['+t.priority+'] '+t.title));card.appendChild(el('small','','@'+t.assignee));var rw=el('div','row');['OPEN','IN_PROGRESS','DONE'].forEach(function(nxt){if(nxt!==st){var b=el('button','',nxt);b.onclick=function(){post('/api/tasks',{action:'status',task_id:String(t.id),status:nxt},loadFeed);};rw.appendChild(b);}});card.appendChild(rw);col.appendChild(card);});kb.appendChild(col);});f.appendChild(kb);});}else if(curView==='decs'){fetch('/api/decisions').then(function(r){return r.json();}).then(function(d){d.forEach(function(x){var c=el('div','msg');c.appendChild(el('b','','Decision #'+x.id+' ['+x.status+'] ('+x.yes+'/'+x.quorum+')'));c.appendChild(el('div','msg-body',x.title));if(x.has_pqc)c.appendChild(el('span','pill','FIPS 204 ML-DSA-65 SIGNED'));var rw=el('div','row');var vy=el('button','','Vote YES (PQC)');vy.onclick=function(){post('/api/decisions',{action:'vote',decision_id:String(x.id),voter:q('sender').value,vote:'yes',pq_seed:q('d-seed').value},loadFeed);};var vn=el('button','','Vote NO');vn.onclick=function(){post('/api/decisions',{action:'vote',decision_id:String(x.id),voter:q('sender').value,vote:'no'},loadFeed);};rw.appendChild(vy);rw.appendChild(vn);c.appendChild(rw);f.appendChild(c);});});}else if(curView==='polls'){fetch('/api/polls?channel='+encodeURIComponent(curCh)).then(function(r){return r.json();}).then(function(d){d.forEach(function(p){var c=el('div','msg');c.appendChild(el('b','','Poll #'+p.id+': '+p.question));var tot=p.counts.reduce(function(a,b){return a+b;},0)||1;p.options.forEach(function(opt,idx){var cnt=p.counts[idx]||0;var btn=el('button','',opt+' ('+cnt+')');btn.onclick=function(){post('/api/polls',{action:'vote',poll_id:String(p.id),option:String(idx),voter:q('sender').value},loadFeed);};var bar=el('div','poll-bar');var fill=el('div','poll-fill');fill.style.width=Math.round(cnt*100/tot)+'%';bar.appendChild(fill);c.appendChild(btn);c.appendChild(bar);});f.appendChild(c);});});}else if(curView==='files'){fetch('/api/files').then(function(r){return r.json();}).then(function(d){d.forEach(function(x){var c=el('div','msg');c.appendChild(el('b','',x.name+' ('+x.bytes+'B)'));c.appendChild(el('small','','sha256:'+x.sha256.slice(0,16)+' | #'+x.channel+' by '+x.uploader));var a=el('a','','Download');a.href='/api/files/download?name='+encodeURIComponent(x.name);a.style.color='var(--acc)';c.appendChild(a);f.appendChild(c);});});}else if(curView==='auto'){fetch('/api/automations').then(function(r){return r.json();}).then(function(d){d.forEach(function(a){var c=el('div','msg');c.appendChild(el('b','','Rule #'+a.id+': #'+a.channel+' keyword \"'+a.keyword+'\" -> @'+a.assignee));f.appendChild(c);});});}else if(curView==='notif'){fetch('/api/notifications').then(function(r){return r.json();}).then(function(d){d.forEach(function(n){var c=el('div','msg');c.appendChild(el('b','',(n.read?'[READ] ':'[UNREAD] ')+'@'+n.target));c.appendChild(el('div','',n.summary));f.appendChild(c);});});}}\n\
q('btn-new-ch').onclick=function(){var n=q('new-ch').value.trim();if(!n)return;post('/api/channels',{name:n,private:q('new-priv').value},function(){curCh=n;q('new-ch').value='';loadChannels();setView('chat');});};\n\
q('btn-new-dm').onclick=function(){var to=q('dm-to').value.trim();if(!to)return;post('/api/dm',{from:q('sender').value,to:to,body:'Started DM with @'+to},function(){q('dm-to').value='';loadChannels();});};\n\
q('btn-send').onclick=function(){var b=q('msg-body').value;if(!b)return;post('/api/post',{channel:curCh,thread_id:'0',sender:q('sender').value,body:b},function(){q('msg-body').value='';loadFeed();loadChannels();});};\n\
q('btn-th-send').onclick=function(){var b=q('th-msg').value;if(!b||!curThread)return;post('/api/post',{channel:curCh,thread_id:String(curThread),sender:q('sender').value,body:b},function(){q('th-msg').value='';loadThread();});};\n\
q('btn-task-add').onclick=function(){post('/api/tasks',{action:'create',title:q('t-title').value,assignee:q('t-who').value,priority:q('t-prio').value,creator:q('sender').value},function(){q('t-title').value='';loadFeed();});};\n\
q('btn-dec-add').onclick=function(){post('/api/decisions',{action:'propose',title:q('d-title').value,proposer:q('sender').value,quorum:q('d-quorum').value},function(){q('d-title').value='';loadFeed();});};\n\
q('btn-poll-add').onclick=function(){post('/api/polls',{action:'create',channel:curCh,question:q('p-q').value,options:q('p-opts').value,creator:q('sender').value},function(){q('p-q').value='';q('p-opts').value='';loadFeed();});};\n\
q('btn-file-add').onclick=function(){post('/api/files',{channel:curCh,uploader:q('sender').value,filename:q('f-name').value,content:q('f-body').value},function(){q('f-name').value='';q('f-body').value='';loadFeed();});};\n\
q('btn-auto-add').onclick=function(){post('/api/automations',{channel:curCh,keyword:q('a-kw').value,assignee:q('a-who').value},function(){q('a-kw').value='';loadFeed();});};\n\
q('my-status').onchange=function(){post('/api/presence',{name:q('sender').value,status:q('my-status').value,role:'user',note:'live'},loadPresence);};\n\
q('btn-pinned').onclick=function(){showPinned=!showPinned;q('btn-pinned').textContent=showPinned?'All Msgs':'Pinned';loadFeed();};\n\
q('btn-verify').onclick=function(){fetch('/api/verify').then(function(r){return r.text();}).then(function(t){q('hdr-topic').textContent=t;});};\n\
q('btn-search').onclick=function(){fetch('/api/search?q='+encodeURIComponent(q('search').value)).then(function(r){return r.json();}).then(function(d){var f=q('feed');f.replaceChildren();d.forEach(function(m){f.appendChild(renderMsgCard(m,false));});});};\n\
function openCmdk(){q('cmdk').classList.add('open');q('cmdk-in').focus();}q('btn-cmdk').onclick=openCmdk;q('btn-cmdk-close').onclick=function(){q('cmdk').classList.remove('open');};\n\
document.addEventListener('keydown',function(e){if((e.ctrlKey||e.metaKey)&&e.key.toLowerCase()==='k'){e.preventDefault();openCmdk();}});\n\
q('cmdk-in').oninput=function(){var v=q('cmdk-in').value.toLowerCase(),bx=q('cmdk-res');bx.replaceChildren();allChs.filter(function(c){return c.name.toLowerCase().indexOf(v)>=0;}).forEach(function(c){var r=el('div','ch-row','#'+c.name);r.onclick=function(){curCh=c.name;q('hdr-title').textContent='#'+curCh;q('cmdk').classList.remove('open');setView('chat');loadChannels();};bx.appendChild(r);});};\n\
function connectSse(){if(typeof EventSource==='undefined')return;es=new EventSource('/api/events');es.onmessage=function(){loadFeed();loadChannels();loadPresence();if(curThread)loadThread();};}\n\
loadChannels();loadPresence();loadFeed();connectSse();\n\
</script></body></html>",
    );
    h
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
