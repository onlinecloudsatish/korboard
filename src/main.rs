mod board;
mod pqc;
mod security;
mod server;

use board::BoardState;
use std::fs;
use std::path::Path;

fn print_help() {
    println!(
        "korboard {} — Ultra-light Human + AI Agent Collaboration Platform (Slack / msgboard alternative)

USAGE:
  korboard <COMMAND> [ARGS]

COMMANDS:
  channel <create NAME [--topic T] | list> [--dir WS]
  post <CHANNEL> <BODY> [--as SENDER] [--thread ID] [--dir WS]
  dm <FROM> <TO> <BODY> [--dir WS]
  history <CHANNEL> [--dir WS]
  search <QUERY> [--dir WS]
  task-create <TITLE> [--assignee WHO] [--as CREATOR] [--dir WS]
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
                let mut i = 3;
                while i < args.len() {
                    if args[i] == "--topic" && i + 1 < args.len() { topic = args[i + 1].clone(); i += 2; } else { i += 1; }
                }
                match st.ensure_channel(name, &topic, 0) {
                    Ok(c) => { println!("CHANNEL #{c}"); 0 }
                    Err(e) => { eprintln!("{e}"); 1 }
                }
            } else {
                for c in st.channels.values() {
                    println!("#{} | {}", c.name, c.topic);
                }
                0
            }
        }
        "post" => {
            if args.len() < 3 {
                eprintln!("usage: korboard post <CHANNEL> <BODY> [--as SENDER] [--thread ID] [--dir WS]");
                return 1;
            }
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
            let mut st = match BoardState::open(Path::new(&ws)) {
                Ok(s) => s,
                Err(e) => { eprintln!("{e}"); return 1; }
            };
            match st.post_message(ch, tid, &sender, body) {
                Ok(m) => {
                    println!("POSTED #{} in #{} by @{}{}", m.id, m.channel, m.sender, if m.flagged_injection { " [INJECTION_GUARD]" } else { "" });
                    0
                }
                Err(e) => { eprintln!("{e}"); 1 }
            }
        }
        "dm" => {
            if args.len() < 4 {
                eprintln!("usage: korboard dm <FROM> <TO> <BODY> [--dir WS]");
                return 1;
            }
            let mut st = match BoardState::open(Path::new(&ws)) {
                Ok(s) => s,
                Err(e) => { eprintln!("{e}"); return 1; }
            };
            match st.send_dm(&args[1], &args[2], &args[3]) {
                Ok(m) => { println!("DM #{} saved in {}", m.id, m.channel); 0 }
                Err(e) => { eprintln!("{e}"); 1 }
            }
        }
        "history" => {
            let ch = args.get(1).map(|s| s.as_str()).unwrap_or("general");
            let st = match BoardState::open(Path::new(&ws)) {
                Ok(s) => s,
                Err(e) => { eprintln!("{e}"); return 1; }
            };
            for m in st.messages.iter().filter(|m| m.channel == ch) {
                let th = if m.thread_id > 0 { format!(" (re #{})", m.thread_id) } else { String::new() };
                println!("#{}{th} @{}: {}", m.id, m.sender, m.body);
            }
            0
        }
        "search" => {
            let q = args.get(1).map(|s| s.as_str()).unwrap_or("");
            let st = match BoardState::open(Path::new(&ws)) {
                Ok(s) => s,
                Err(e) => { eprintln!("{e}"); return 1; }
            };
            for m in st.search(q) {
                println!("#{} [{}] @{}: {}", m.id, m.channel, m.sender, m.body);
            }
            0
        }
        "task-create" => {
            if args.len() < 2 {
                eprintln!("usage: korboard task-create <TITLE> [--assignee WHO] [--as CREATOR]");
                return 1;
            }
            let title = &args[1];
            let mut assignee = "agent-1".to_string();
            let mut creator = "human".to_string();
            let mut i = 2;
            while i < args.len() {
                match args[i].as_str() {
                    "--assignee" if i + 1 < args.len() => { assignee = args[i + 1].clone(); i += 2; }
                    "--as" if i + 1 < args.len() => { creator = args[i + 1].clone(); i += 2; }
                    _ => { i += 1; }
                }
            }
            let mut st = match BoardState::open(Path::new(&ws)) {
                Ok(s) => s,
                Err(e) => { eprintln!("{e}"); return 1; }
            };
            match st.create_task(title, &assignee, &creator) {
                Ok(t) => { println!("TASK #{} [{}] {} (@{})", t.id, t.status, t.title, t.assignee); 0 }
                Err(e) => { eprintln!("{e}"); 1 }
            }
        }
        "task-assign" => {
            if args.len() < 3 { return 1; }
            let tid: u64 = args[1].parse().unwrap_or(0);
            let mut st = match BoardState::open(Path::new(&ws)) {
                Ok(s) => s,
                Err(e) => { eprintln!("{e}"); return 1; }
            };
            match st.assign_task(tid, &args[2]) {
                Ok(t) => { println!("TASK #{} assigned to @{}", t.id, t.assignee); 0 }
                Err(e) => { eprintln!("{e}"); 1 }
            }
        }
        "task-done" => {
            if args.len() < 2 { return 1; }
            let tid: u64 = args[1].parse().unwrap_or(0);
            let mut st = match BoardState::open(Path::new(&ws)) {
                Ok(s) => s,
                Err(e) => { eprintln!("{e}"); return 1; }
            };
            match st.complete_task(tid) {
                Ok(t) => { println!("TASK #{} DONE", t.id); 0 }
                Err(e) => { eprintln!("{e}"); 1 }
            }
        }
        "tasks" => {
            let st = match BoardState::open(Path::new(&ws)) {
                Ok(s) => s,
                Err(e) => { eprintln!("{e}"); return 1; }
            };
            for t in &st.tasks {
                println!("#{} [{}] {} (@{})", t.id, t.status, t.title, t.assignee);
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
            let mut st = match BoardState::open(Path::new(&ws)) {
                Ok(s) => s,
                Err(e) => { eprintln!("{e}"); return 1; }
            };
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
            let mut st = match BoardState::open(Path::new(&ws)) {
                Ok(s) => s,
                Err(e) => { eprintln!("{e}"); return 1; }
            };
            match st.vote_decision(did, &voter, approve, pq_seed.as_deref()) {
                Ok(d) => {
                    println!("DECISION #{} {} ({}/{})", d.id, d.status, d.yes_voters.len(), d.quorum);
                    if !d.pq_receipt.is_empty() {
                        println!("PQ_RECEIPT={}", d.pq_receipt);
                    }
                    0
                }
                Err(e) => { eprintln!("{e}"); 1 }
            }
        }
        "decisions" => {
            let st = match BoardState::open(Path::new(&ws)) {
                Ok(s) => s,
                Err(e) => { eprintln!("{e}"); return 1; }
            };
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
            let bytes = match fs::read(local_file) {
                Ok(b) => b,
                Err(e) => { eprintln!("read file failed: {e}"); return 1; }
            };
            let fname = Path::new(local_file).file_name().and_then(|n| n.to_str()).unwrap_or("file.bin");
            let mut st = match BoardState::open(Path::new(&ws)) {
                Ok(s) => s,
                Err(e) => { eprintln!("{e}"); return 1; }
            };
            match st.attach_file(ch, &uploader, fname, &bytes) {
                Ok(f) => { println!("ATTACHED {} ({}B, sha256={})", f.name, f.size_bytes, &f.sha256_hex[..16]); 0 }
                Err(e) => { eprintln!("{e}"); 1 }
            }
        }
        "files" => {
            let st = match BoardState::open(Path::new(&ws)) {
                Ok(s) => s,
                Err(e) => { eprintln!("{e}"); return 1; }
            };
            for f in &st.files {
                println!("{} | {}B | #{} by @{}", f.name, f.size_bytes, f.channel, f.uploader);
            }
            0
        }
        "notify" => {
            let target = args.get(1).map(|s| s.as_str()).unwrap_or("");
            let ack = args.iter().any(|a| a == "--ack");
            let mut st = match BoardState::open(Path::new(&ws)) {
                Ok(s) => s,
                Err(e) => { eprintln!("{e}"); return 1; }
            };
            for n in st.notifications.iter().filter(|n| target.is_empty() || n.target == target) {
                println!("#{} [{}] @{}: {}", n.id, if n.read { "READ" } else { "UNREAD" }, n.target, n.summary);
            }
            if ack && !target.is_empty() {
                let _ = st.ack_notifications(target);
            }
            0
        }
        "verify-ledger" => {
            match board::verify_wal_ledger(Path::new(&ws)) {
                Ok((n, h)) => { println!("WAL LEDGER VALID ({n} entries, head={h})"); 0 }
                Err(e) => { eprintln!("WAL VERIFY FAILED: {e}"); 2 }
            }
        }
        "mcp" => match server::serve_mcp_stdio(Path::new(&ws)) {
            Ok(()) => 0,
            Err(e) => { eprintln!("{e}"); 1 }
        },
        "ui" => {
            let mut listen = "127.0.0.1:7879".to_string();
            let mut i = 1;
            while i < args.len() {
                if args[i] == "--listen" && i + 1 < args.len() { listen = args[i + 1].clone(); i += 2; } else { i += 1; }
            }
            match server::serve_http_ui(Path::new(&ws), &listen, None) {
                Ok(()) => 0,
                Err(e) => { eprintln!("{e}"); 1 }
            }
        }
        "--version" | "-V" | "version" => {
            println!("korboard {}", env!("CARGO_PKG_VERSION"));
            0
        }
        "help" | "-h" | "--help" => {
            print_help();
            0
        }
        other => {
            eprintln!("unknown command `{other}` (run `korboard help`)");
            1
        }
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    std::process::exit(run_cli(&args));
}
