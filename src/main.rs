mod board;
mod pqc;
mod security;
mod server;

use board::BoardState;
use std::fs;
use std::path::Path;
use std::process::Command;
use std::sync::{Arc, Mutex};

fn print_help() {
    println!(
        "korboard {} — Ultra-light Human + AI Agent Collaboration & Decision Platform (Slack / msgboard alternative)

USAGE:
  korboard <COMMAND> [ARGS]

COMMANDS:
  channel <create NAME [--topic T] [--private] | star NAME | list> [--dir WS]
  post <CHANNEL> <BODY> [--as SENDER] [--thread ID] [--dir WS]
  edit <MSG_ID> <NEW_BODY> [--dir WS]
  delete <MSG_ID> [--dir WS]
  react <MSG_ID> <EMOJI> [--as USER] [--dir WS]
  pin <MSG_ID> [--unpin] [--dir WS]
  dm <FROM> <TO> <BODY> [--dir WS]
  history <CHANNEL> [--dir WS]
  search <QUERY> [--dir WS]
  poll-create <CHANNEL> <QUESTION> --options \"A;B;C\" [--as USER] [--dir WS]
  poll-vote <POLL_ID> <OPTION_IDX> [--as USER] [--dir WS]
  canvas-set <CHANNEL> <MARKDOWN> [--dir WS]
  canvas-get <CHANNEL> [--dir WS]
  presence <NAME> <STATUS> [--role human|agent] [--note NOTE] [--dir WS]
  auto-add <CHANNEL> <KEYWORD> --assignee WHO [--dir WS]
  task-create <TITLE> [--assignee WHO] [--priority P] [--as CREATOR] [--dir WS]
  task-status <ID> <OPEN|IN_PROGRESS|DONE> [--dir WS]
  task-assign <ID> <WHO> [--dir WS]
  task-done <ID> [--dir WS]
  tasks [--dir WS]
  decision-propose <TITLE> [--quorum N] [--as PROPOSER] [--dir WS]
  decision-vote <ID> [--as VOTER] [--yes | --no] [--pq-seed SEED] [--dir WS]
  decisions [--dir WS]
  attach <CHANNEL> <FILE> [--as UPLOADER] [--dir WS]
  files [--dir WS]
  notify <TARGET> [--ack] [--dir WS]
  verify-ledger [--dir WS]
  mcp [--dir WS]
  ui [--dir WS] [--listen 127.0.0.1:7879]
  desktop [--dir WS]
  --version | -V | help",
        env!("CARGO_PKG_VERSION")
    );
}

fn find_dir_flag(args: &[String]) -> String {
    let mut ws = ".korboard".to_string();
    let mut i = 0;
    while i < args.len() {
        if args[i] == "--dir" && i + 1 < args.len() {
            ws = args[i + 1].clone();
            i += 2;
        } else {
            i += 1;
        }
    }
    ws
}

fn launch_desktop_window(url: &str) -> Result<i32, String> {
    if cfg!(target_os = "macos") {
        let st = Command::new("open").args(["-n", "-a", "Google Chrome", "--args", &format!("--app={url}")]).status();
        if let Ok(s) = st {
            if s.success() { return Ok(0); }
        }
        Command::new("open").arg(url).status().map_err(|e| e.to_string())?;
        return Ok(0);
    }
    if cfg!(target_os = "windows") {
        for exe in ["msedge", "chrome"] {
            if let Ok(mut ch) = Command::new(exe).arg(format!("--app={url}")).spawn() {
                let _ = ch.wait();
                return Ok(0);
            }
        }
        return Err("neither Edge nor Chrome found on PATH".into());
    }
    for bin in ["google-chrome", "chromium", "chromium-browser", "brave-browser"] {
        if let Ok(mut ch) = Command::new(bin)
            .args([&format!("--app={url}"), "--new-window", "--no-first-run"])
            .spawn()
        {
            let _ = ch.wait();
            return Ok(0);
        }
    }
    Err("no Chromium/Chrome binary found for `korboard desktop` (use `korboard ui` instead)".into())
}

fn run_cli(args: &[String]) -> i32 {
    let sub = args.first().map(|s| s.as_str()).unwrap_or("help");
    let ws = find_dir_flag(args);
    match sub {
        "channel" => {
            let act = args.get(1).map(|s| s.as_str()).unwrap_or("list");
            let mut st = match BoardState::open(Path::new(&ws)) {
                Ok(s) => s,
                Err(e) => { eprintln!("{e}"); return 1; }
            };
            if act == "create" && args.len() >= 3 {
                let name = &args[2];
                let mut topic = "Shared channel".to_string();
                let mut priv_f = false;
                let mut i = 3;
                while i < args.len() {
                    if args[i] == "--topic" && i + 1 < args.len() { topic = args[i + 1].clone(); i += 2; }
                    else if args[i] == "--private" { priv_f = true; i += 1; }
                    else { i += 1; }
                }
                match st.ensure_channel_opts(name, &topic, priv_f, 0) {
                    Ok(c) => { println!("CHANNEL #{c}"); 0 }
                    Err(e) => { eprintln!("{e}"); 1 }
                }
            } else if act == "star" && args.len() >= 3 {
                match st.star_channel(&args[2], true) {
                    Ok(()) => { println!("STARRED #{}", args[2]); 0 }
                    Err(e) => { eprintln!("{e}"); 1 }
                }
            } else {
                for c in st.channels.values() {
                    println!("{}#{} | {}", if c.is_private { "[PRIV] " } else { "" }, c.name, c.topic);
                }
                0
            }
        }
        "post" => {
            if args.len() < 3 { eprintln!("usage: korboard post <CHANNEL> <BODY> [--as SENDER] [--thread ID]"); return 1; }
            let ch = &args[1];
            let body = &args[2];
            let mut sender = "human".to_string();
            let mut tid = 0u64;
            let mut i = 3;
            while i < args.len() {
                match args[i].as_str() {
                    "--as" if i + 1 < args.len() => { sender = args[i + 1].clone(); i += 2; }
                    "--thread" if i + 1 < args.len() => { tid = args[i + 1].parse().unwrap_or(0); i += 2; }
                    _ => { i += 1; }
                }
            }
            let mut st = match BoardState::open(Path::new(&ws)) { Ok(s) => s, Err(e) => { eprintln!("{e}"); return 1; } };
            match st.post_message(ch, tid, &sender, body) {
                Ok(m) => { println!("POSTED #{} in #{} by @{}{}", m.id, m.channel, m.sender, if m.flagged_injection { " [INJECTION_GUARD]" } else { "" }); 0 }
                Err(e) => { eprintln!("{e}"); 1 }
            }
        }
        "edit" => {
            if args.len() < 3 { return 1; }
            let mid: u64 = args[1].parse().unwrap_or(0);
            let mut st = match BoardState::open(Path::new(&ws)) { Ok(s) => s, Err(e) => { eprintln!("{e}"); return 1; } };
            match st.edit_message(mid, &args[2]) {
                Ok(()) => { println!("EDITED #{mid}"); 0 }
                Err(e) => { eprintln!("{e}"); 1 }
            }
        }
        "delete" => {
            if args.len() < 2 { return 1; }
            let mid: u64 = args[1].parse().unwrap_or(0);
            let mut st = match BoardState::open(Path::new(&ws)) { Ok(s) => s, Err(e) => { eprintln!("{e}"); return 1; } };
            match st.delete_message(mid) {
                Ok(()) => { println!("DELETED #{mid}"); 0 }
                Err(e) => { eprintln!("{e}"); 1 }
            }
        }
        "react" => {
            if args.len() < 3 { return 1; }
            let mid: u64 = args[1].parse().unwrap_or(0);
            let emoji = &args[2];
            let mut user = "human".to_string();
            let mut i = 3;
            while i < args.len() {
                if args[i] == "--as" && i + 1 < args.len() { user = args[i + 1].clone(); i += 2; } else { i += 1; }
            }
            let mut st = match BoardState::open(Path::new(&ws)) { Ok(s) => s, Err(e) => { eprintln!("{e}"); return 1; } };
            match st.toggle_reaction(mid, emoji, &user) {
                Ok(()) => { println!("REACTED #{mid} :{emoji}:"); 0 }
                Err(e) => { eprintln!("{e}"); 1 }
            }
        }
        "pin" => {
            if args.len() < 2 { return 1; }
            let mid: u64 = args[1].parse().unwrap_or(0);
            let unpin = args.iter().any(|a| a == "--unpin");
            let mut st = match BoardState::open(Path::new(&ws)) { Ok(s) => s, Err(e) => { eprintln!("{e}"); return 1; } };
            match st.set_pin(mid, !unpin) {
                Ok(()) => { println!("{} #{mid}", if unpin { "UNPINNED" } else { "PINNED" }); 0 }
                Err(e) => { eprintln!("{e}"); 1 }
            }
        }
        "dm" => {
            if args.len() < 4 { return 1; }
            let mut st = match BoardState::open(Path::new(&ws)) { Ok(s) => s, Err(e) => { eprintln!("{e}"); return 1; } };
            match st.send_dm(&args[1], &args[2], &args[3]) {
                Ok(m) => { println!("DM #{} saved in {}", m.id, m.channel); 0 }
                Err(e) => { eprintln!("{e}"); 1 }
            }
        }
        "history" => {
            let ch = args.get(1).map(|s| s.as_str()).unwrap_or("general");
            let st = match BoardState::open(Path::new(&ws)) { Ok(s) => s, Err(e) => { eprintln!("{e}"); return 1; } };
            for m in st.messages.iter().filter(|m| m.channel == ch && !m.deleted) {
                let th = if m.thread_id > 0 { format!(" (re #{})", m.thread_id) } else { String::new() };
                println!("#{}{th} @{}: {}", m.id, m.sender, m.body);
            }
            0
        }
        "search" => {
            let q = args.get(1).map(|s| s.as_str()).unwrap_or("");
            let st = match BoardState::open(Path::new(&ws)) { Ok(s) => s, Err(e) => { eprintln!("{e}"); return 1; } };
            for m in st.search(q) {
                println!("#{} [{}] @{}: {}", m.id, m.channel, m.sender, m.body);
            }
            0
        }
        "poll-create" => {
            if args.len() < 3 { return 1; }
            let ch = &args[1];
            let q = &args[2];
            let mut opts_raw = "Yes;No".to_string();
            let mut who = "human".to_string();
            let mut i = 3;
            while i < args.len() {
                match args[i].as_str() {
                    "--options" if i + 1 < args.len() => { opts_raw = args[i + 1].clone(); i += 2; }
                    "--as" if i + 1 < args.len() => { who = args[i + 1].clone(); i += 2; }
                    _ => { i += 1; }
                }
            }
            let opts: Vec<String> = opts_raw.split(';').map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect();
            let mut st = match BoardState::open(Path::new(&ws)) { Ok(s) => s, Err(e) => { eprintln!("{e}"); return 1; } };
            match st.create_poll(ch, q, &opts, &who) {
                Ok(p) => { println!("POLL #{} {}", p.id, p.question); 0 }
                Err(e) => { eprintln!("{e}"); 1 }
            }
        }
        "poll-vote" => {
            if args.len() < 3 { return 1; }
            let pid: u64 = args[1].parse().unwrap_or(0);
            let opt: usize = args[2].parse().unwrap_or(0);
            let mut who = "human".to_string();
            let mut i = 3;
            while i < args.len() {
                if args[i] == "--as" && i + 1 < args.len() { who = args[i + 1].clone(); i += 2; } else { i += 1; }
            }
            let mut st = match BoardState::open(Path::new(&ws)) { Ok(s) => s, Err(e) => { eprintln!("{e}"); return 1; } };
            match st.vote_poll(pid, opt, &who) {
                Ok(p) => { println!("POLL_VOTED #{} opt={opt}", p.id); 0 }
                Err(e) => { eprintln!("{e}"); 1 }
            }
        }
        "canvas-set" => {
            if args.len() < 3 { return 1; }
            let mut st = match BoardState::open(Path::new(&ws)) { Ok(s) => s, Err(e) => { eprintln!("{e}"); return 1; } };
            match st.update_canvas(&args[1], &args[2]) {
                Ok(()) => { println!("CANVAS UPDATED #{}", args[1]); 0 }
                Err(e) => { eprintln!("{e}"); 1 }
            }
        }
        "canvas-get" => {
            let ch = args.get(1).map(|s| s.as_str()).unwrap_or("general");
            let st = match BoardState::open(Path::new(&ws)) { Ok(s) => s, Err(e) => { eprintln!("{e}"); return 1; } };
            println!("{}", st.canvases.get(ch).map(|s| s.as_str()).unwrap_or(""));
            0
        }
        "presence" => {
            if args.len() < 3 { return 1; }
            let mut role = "human".to_string();
            let mut note = String::new();
            let mut i = 3;
            while i < args.len() {
                match args[i].as_str() {
                    "--role" if i + 1 < args.len() => { role = args[i + 1].clone(); i += 2; }
                    "--note" if i + 1 < args.len() => { note = args[i + 1].clone(); i += 2; }
                    _ => { i += 1; }
                }
            }
            let mut st = match BoardState::open(Path::new(&ws)) { Ok(s) => s, Err(e) => { eprintln!("{e}"); return 1; } };
            match st.set_presence(&args[1], &args[2], &role, &note) {
                Ok(()) => { println!("PRESENCE {} -> {}", args[1], args[2]); 0 }
                Err(e) => { eprintln!("{e}"); 1 }
            }
        }
        "auto-add" => {
            if args.len() < 3 { return 1; }
            let mut who = "agent-1".to_string();
            let mut i = 3;
            while i < args.len() {
                if args[i] == "--assignee" && i + 1 < args.len() { who = args[i + 1].clone(); i += 2; } else { i += 1; }
            }
            let mut st = match BoardState::open(Path::new(&ws)) { Ok(s) => s, Err(e) => { eprintln!("{e}"); return 1; } };
            match st.add_automation(&args[1], &args[2], &who) {
                Ok(a) => { println!("AUTO #{} [{} -> @{}]", a.id, a.keyword, a.assignee); 0 }
                Err(e) => { eprintln!("{e}"); 1 }
            }
        }
        "task-create" => {
            if args.len() < 2 { return 1; }
            let title = &args[1];
            let mut assignee = "agent-1".to_string();
            let mut creator = "human".to_string();
            let mut prio = "MED".to_string();
            let mut i = 2;
            while i < args.len() {
                match args[i].as_str() {
                    "--assignee" if i + 1 < args.len() => { assignee = args[i + 1].clone(); i += 2; }
                    "--priority" if i + 1 < args.len() => { prio = args[i + 1].clone(); i += 2; }
                    "--as" if i + 1 < args.len() => { creator = args[i + 1].clone(); i += 2; }
                    _ => { i += 1; }
                }
            }
            let mut st = match BoardState::open(Path::new(&ws)) { Ok(s) => s, Err(e) => { eprintln!("{e}"); return 1; } };
            match st.create_task_with_prio(title, &assignee, &creator, &prio) {
                Ok(t) => { println!("TASK #{} [{}][{}] {} (@{})", t.id, t.status, t.priority, t.title, t.assignee); 0 }
                Err(e) => { eprintln!("{e}"); 1 }
            }
        }
        "task-status" => {
            if args.len() < 3 { return 1; }
            let tid: u64 = args[1].parse().unwrap_or(0);
            let mut st = match BoardState::open(Path::new(&ws)) { Ok(s) => s, Err(e) => { eprintln!("{e}"); return 1; } };
            match st.set_task_status(tid, &args[2]) {
                Ok(t) => { println!("TASK #{} {}", t.id, t.status); 0 }
                Err(e) => { eprintln!("{e}"); 1 }
            }
        }
        "task-assign" => {
            if args.len() < 3 { return 1; }
            let tid: u64 = args[1].parse().unwrap_or(0);
            let mut st = match BoardState::open(Path::new(&ws)) { Ok(s) => s, Err(e) => { eprintln!("{e}"); return 1; } };
            match st.assign_task(tid, &args[2]) {
                Ok(t) => { println!("TASK #{} assigned to @{}", t.id, t.assignee); 0 }
                Err(e) => { eprintln!("{e}"); 1 }
            }
        }
        "task-done" => {
            if args.len() < 2 { return 1; }
            let tid: u64 = args[1].parse().unwrap_or(0);
            let mut st = match BoardState::open(Path::new(&ws)) { Ok(s) => s, Err(e) => { eprintln!("{e}"); return 1; } };
            match st.complete_task(tid) {
                Ok(t) => { println!("TASK #{} DONE", t.id); 0 }
                Err(e) => { eprintln!("{e}"); 1 }
            }
        }
        "tasks" => {
            let st = match BoardState::open(Path::new(&ws)) { Ok(s) => s, Err(e) => { eprintln!("{e}"); return 1; } };
            for t in &st.tasks {
                println!("#{} [{}][{}] {} (@{})", t.id, t.status, t.priority, t.title, t.assignee);
            }
            0
        }
        "decision-propose" => {
            if args.len() < 2 { return 1; }
            let title = &args[1];
            let mut proposer = "human".to_string();
            let mut quorum = 2usize;
            let mut i = 2;
            while i < args.len() {
                match args[i].as_str() {
                    "--as" if i + 1 < args.len() => { proposer = args[i + 1].clone(); i += 2; }
                    "--quorum" if i + 1 < args.len() => { quorum = args[i + 1].parse().unwrap_or(2); i += 2; }
                    _ => { i += 1; }
                }
            }
            let mut st = match BoardState::open(Path::new(&ws)) { Ok(s) => s, Err(e) => { eprintln!("{e}"); return 1; } };
            match st.propose_decision(title, &proposer, quorum) {
                Ok(d) => { println!("DECISION #{} OPEN (quorum={})", d.id, d.quorum); 0 }
                Err(e) => { eprintln!("{e}"); 1 }
            }
        }
        "decision-vote" => {
            if args.len() < 2 { return 1; }
            let did: u64 = args[1].parse().unwrap_or(0);
            let mut voter = "human".to_string();
            let mut approve = true;
            let mut pq_seed: Option<String> = None;
            let mut i = 2;
            while i < args.len() {
                match args[i].as_str() {
                    "--as" if i + 1 < args.len() => { voter = args[i + 1].clone(); i += 2; }
                    "--no" => { approve = false; i += 1; }
                    "--yes" => { approve = true; i += 1; }
                    "--pq-seed" if i + 1 < args.len() => { pq_seed = Some(args[i + 1].clone()); i += 2; }
                    _ => { i += 1; }
                }
            }
            let mut st = match BoardState::open(Path::new(&ws)) { Ok(s) => s, Err(e) => { eprintln!("{e}"); return 1; } };
            match st.vote_decision(did, &voter, approve, pq_seed.as_deref()) {
                Ok(d) => {
                    println!("DECISION #{} {} ({}/{})", d.id, d.status, d.yes_voters.len(), d.quorum);
                    if !d.pq_receipt.is_empty() { println!("PQ_RECEIPT={}", d.pq_receipt); }
                    0
                }
                Err(e) => { eprintln!("{e}"); 1 }
            }
        }
        "decisions" => {
            let st = match BoardState::open(Path::new(&ws)) { Ok(s) => s, Err(e) => { eprintln!("{e}"); return 1; } };
            for d in &st.decisions {
                println!("#{} [{}] {} ({}/{})", d.id, d.status, d.title, d.yes_voters.len(), d.quorum);
            }
            0
        }
        "attach" => {
            if args.len() < 3 { return 1; }
            let ch = &args[1];
            let local_file = &args[2];
            let mut uploader = "human".to_string();
            let mut i = 3;
            while i < args.len() {
                if args[i] == "--as" && i + 1 < args.len() { uploader = args[i + 1].clone(); i += 2; } else { i += 1; }
            }
            let bytes = match fs::read(local_file) { Ok(b) => b, Err(e) => { eprintln!("read file failed: {e}"); return 1; } };
            let fname = Path::new(local_file).file_name().and_then(|n| n.to_str()).unwrap_or("file.bin");
            let mut st = match BoardState::open(Path::new(&ws)) { Ok(s) => s, Err(e) => { eprintln!("{e}"); return 1; } };
            match st.attach_file(ch, &uploader, fname, &bytes) {
                Ok(f) => { println!("ATTACHED {} ({}B, sha256={})", f.name, f.size_bytes, &f.sha256_hex[..16]); 0 }
                Err(e) => { eprintln!("{e}"); 1 }
            }
        }
        "files" => {
            let st = match BoardState::open(Path::new(&ws)) { Ok(s) => s, Err(e) => { eprintln!("{e}"); return 1; } };
            for f in &st.files {
                println!("{} | {}B | #{} by @{}", f.name, f.size_bytes, f.channel, f.uploader);
            }
            0
        }
        "notify" => {
            let target = args.get(1).map(|s| s.as_str()).unwrap_or("");
            let ack = args.iter().any(|a| a == "--ack");
            let mut st = match BoardState::open(Path::new(&ws)) { Ok(s) => s, Err(e) => { eprintln!("{e}"); return 1; } };
            for n in st.notifications.iter().filter(|n| target.is_empty() || n.target == target) {
                println!("#{} [{}] @{}: {}", n.id, if n.read { "READ" } else { "UNREAD" }, n.target, n.summary);
            }
            if ack && !target.is_empty() { let _ = st.ack_notifications(target); }
            0
        }
        "verify-ledger" => match board::verify_wal_ledger(Path::new(&ws)) {
            Ok((n, h)) => { println!("WAL LEDGER VALID ({n} entries, head={h})"); 0 }
            Err(e) => { eprintln!("WAL VERIFY FAILED: {e}"); 2 }
        },
        "mcp" => match server::serve_mcp_stdio(Path::new(&ws)) { Ok(()) => 0, Err(e) => { eprintln!("{e}"); 1 } },
        "ui" => {
            let mut listen = "127.0.0.1:7879".to_string();
            let mut i = 1;
            while i < args.len() {
                if args[i] == "--listen" && i + 1 < args.len() { listen = args[i + 1].clone(); i += 2; } else { i += 1; }
            }
            match server::serve_http_ui(Path::new(&ws), &listen, None) { Ok(()) => 0, Err(e) => { eprintln!("{e}"); 1 } }
        }
        "desktop" => {
            let slot = Arc::new(Mutex::new(None));
            let slot_c = Arc::clone(&slot);
            let ws_c = ws.clone();
            std::thread::spawn(move || {
                let _ = server::serve_http_ui(Path::new(&ws_c), "127.0.0.1:0", Some(slot_c));
            });
            let mut addr = String::new();
            for _ in 0..200 {
                if let Some(a) = slot.lock().unwrap().clone() { addr = a; break; }
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            if addr.is_empty() {
                eprintln!("failed starting local KorBoard UI server");
                return 1;
            }
            let pref = ["http", "://"].concat();
            let url = format!("{pref}{addr}/");
            match launch_desktop_window(&url) {
                Ok(code) => code,
                Err(e) => { eprintln!("{e} (server URL: {url})"); 1 }
            }
        }
        "--version" | "-V" | "version" => { println!("korboard {}", env!("CARGO_PKG_VERSION")); 0 }
        "help" | "-h" | "--help" => { print_help(); 0 }
        other => { eprintln!("unknown command `{other}` (run `korboard help`)"); 1 }
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    std::process::exit(run_cli(&args));
}
