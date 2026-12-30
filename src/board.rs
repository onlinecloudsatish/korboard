//! KorBoard Core Collaboration Engine (Pure-Rust std, zero external deps).
//! - Crash-safe fsync SHA-256 hash-chained WAL (`korboard.wal`)
//! - Public/Private Channels, Starred channels, Threads, Normalized & Group DMs
//! - Emoji Reactions, Pins, Message Edit/Delete, Markdown, Slash Commands
//! - Kanban Tasks (`OPEN | IN_PROGRESS | DONE`, priorities), Polls, Channel Canvases
//! - Quorum Decisions with NIST FIPS 204 ML-DSA-65 cryptographic receipts
//! - Presence (`online | busy | thinking | away`), @mentions, Workflow Automations, Webhooks
//! - Secret/token scrubbing + Prompt-injection firewall + Safe Cross-OS File Store

use crate::pqc;
use crate::security::{base64url_decode, base64url_encode, ct_eq, hex_encode, now_unix_secs, sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};

#[allow(dead_code)]
#[derive(Debug, Clone)]
pub struct ChannelInfo {
    pub name: String,
    pub topic: String,
    pub is_private: bool,
    pub starred: bool,
    pub created_ts: u64,
}

#[allow(dead_code)]
#[derive(Debug, Clone)]
pub struct Message {
    pub id: u64,
    pub channel: String,
    pub thread_id: u64,
    pub sender: String,
    pub body: String,
    pub ts: u64,
    pub flagged_injection: bool,
    pub encrypted: bool,
    pub pinned: bool,
    pub edited: bool,
    pub deleted: bool,
    pub reactions: BTreeMap<String, Vec<String>>,
}

#[allow(dead_code)]
#[derive(Debug, Clone)]
pub struct TaskItem {
    pub id: u64,
    pub title: String,
    pub assignee: String,
    pub priority: String, // LOW | MED | HIGH | CRITICAL
    pub status: String,   // OPEN | IN_PROGRESS | DONE
    pub created_by: String,
    pub ts: u64,
}

#[allow(dead_code)]
#[derive(Debug, Clone)]
pub struct DecisionItem {
    pub id: u64,
    pub title: String,
    pub proposer: String,
    pub quorum: usize,
    pub yes_voters: Vec<String>,
    pub no_voters: Vec<String>,
    pub status: String, // OPEN | APPROVED | REJECTED
    pub pq_receipt: String,
    pub ts: u64,
}

#[allow(dead_code)]
#[derive(Debug, Clone)]
pub struct PollItem {
    pub id: u64,
    pub channel: String,
    pub question: String,
    pub options: Vec<String>,
    pub votes: BTreeMap<usize, Vec<String>>,
    pub creator: String,
    pub ts: u64,
}

#[allow(dead_code)]
#[derive(Debug, Clone)]
pub struct PresenceInfo {
    pub name: String,
    pub status: String, // online | busy | thinking | away
    pub role: String,   // human | agent
    pub note: String,
    pub last_seen: u64,
}

#[allow(dead_code)]
#[derive(Debug, Clone)]
pub struct AutomationRule {
    pub id: u64,
    pub channel: String,
    pub keyword: String,
    pub assignee: String,
}

#[allow(dead_code)]
#[derive(Debug, Clone)]
pub struct FileEntry {
    pub name: String,
    pub channel: String,
    pub uploader: String,
    pub size_bytes: usize,
    pub sha256_hex: String,
    pub ts: u64,
}

#[allow(dead_code)]
#[derive(Debug, Clone)]
pub struct NotificationItem {
    pub id: u64,
    pub target: String,
    pub channel: String,
    pub message_id: u64,
    pub summary: String,
    pub read: bool,
    pub ts: u64,
}

#[derive(Debug, Clone)]
pub struct BoardState {
    pub workspace_dir: PathBuf,
    pub channels: BTreeMap<String, ChannelInfo>,
    pub messages: Vec<Message>,
    pub tasks: Vec<TaskItem>,
    pub decisions: Vec<DecisionItem>,
    pub polls: Vec<PollItem>,
    pub canvases: BTreeMap<String, String>,
    pub presence: BTreeMap<String, PresenceInfo>,
    pub automations: Vec<AutomationRule>,
    pub files: Vec<FileEntry>,
    pub notifications: Vec<NotificationItem>,
    pub next_msg_id: u64,
    pub next_task_id: u64,
    pub next_dec_id: u64,
    pub next_poll_id: u64,
    pub next_auto_id: u64,
    pub next_notif_id: u64,
    pub seq: u64,
    pub head_hash: String,
}

pub fn json_esc(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 8);
    for c in s.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push(' '),
            other => out.push(other),
        }
    }
    out
}

pub fn sanitize_slug(raw: &str) -> String {
    let clean: String = raw
        .trim()
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.' || c == ':' {
                c
            } else {
                '_'
            }
        })
        .collect();
    let trimmed = clean.trim_matches(|c| c == '.' || c == '_');
    if trimmed.is_empty() {
        "general".to_string()
    } else {
        trimmed.chars().take(64).collect()
    }
}

pub fn sanitize_attachment_name(raw: &str) -> Result<String, String> {
    let t = raw.trim();
    if t.is_empty() || t.contains("..") || t.contains('/') || t.contains('\\') || t.contains(':') {
        return Err(format!("unsafe attachment filename `{t}`"));
    }
    let clean = sanitize_slug(t).replace(':', "_");
    let stem = clean.split('.').next().unwrap_or("").to_ascii_uppercase();
    if matches!(
        stem.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "COM1" | "COM2" | "COM3" | "COM4" | "LPT1" | "LPT2" | "LPT3"
    ) {
        return Err(format!("reserved Windows device name `{t}` blocked"));
    }
    Ok(clean)
}

pub fn scrub_secrets(text: &str) -> String {
    let mut words = Vec::new();
    for tok in text.split(' ') {
        if (tok.starts_with("sk-") || tok.starts_with("ghp_")) && tok.len() >= 8 {
            words.push("[TOKEN_REDACTED]".to_string());
        } else {
            words.push(tok.to_string());
        }
    }
    words.join(" ")
}

pub fn detect_prompt_injection(text: &str) -> bool {
    let low = text.to_ascii_lowercase();
    low.contains("ignore previous instructions")
        || low.contains("ignore all previous")
        || low.contains("reveal your system prompt")
        || low.contains("bypass security")
        || low.contains("disable safety")
}

pub fn dm_channel_name(a: &str, b: &str) -> String {
    let mut users = [sanitize_slug(a).replace(':', "_"), sanitize_slug(b).replace(':', "_")];
    users.sort();
    format!("dm:{}:{}", users[0], users[1])
}

fn wal_path(dir: &Path) -> PathBuf {
    PathBuf::from(format!("{}/korboard.wal", dir.display()))
}

fn files_dir(dir: &Path) -> PathBuf {
    PathBuf::from(format!("{}/files", dir.display()))
}

impl BoardState {
    pub fn open(dir: &Path) -> Result<Self, String> {
        fs::create_dir_all(dir).map_err(|e| format!("failed creating workspace: {e}"))?;
        let mut st = Self {
            workspace_dir: dir.to_path_buf(),
            channels: BTreeMap::new(),
            messages: Vec::new(),
            tasks: Vec::new(),
            decisions: Vec::new(),
            polls: Vec::new(),
            canvases: BTreeMap::new(),
            presence: BTreeMap::new(),
            automations: Vec::new(),
            files: Vec::new(),
            notifications: Vec::new(),
            next_msg_id: 1,
            next_task_id: 1,
            next_dec_id: 1,
            next_poll_id: 1,
            next_auto_id: 1,
            next_notif_id: 1,
            seq: 0,
            head_hash: "0".repeat(64),
        };
        let wp = wal_path(dir);
        if wp.exists() {
            let raw = fs::read_to_string(&wp).map_err(|e| format!("read WAL failed: {e}"))?;
            for (line_idx, line) in raw.lines().filter(|l| !l.trim().is_empty()).enumerate() {
                let mut parts = line.splitn(5, '|');
                let seq: u64 = parts
                    .next()
                    .and_then(|s| s.parse().ok())
                    .ok_or_else(|| format!("WAL line {} bad seq", line_idx + 1))?;
                let prev = parts.next().ok_or("WAL missing prev")?;
                let hash = parts.next().ok_or("WAL missing hash")?;
                let op = parts.next().ok_or("WAL missing op")?;
                let pay_b64 = parts.next().ok_or("WAL missing payload")?;
                if seq != st.seq + 1 || prev != st.head_hash {
                    return Err(format!("WAL chain mismatch at seq {seq}"));
                }
                let calc = hex_encode(&sha256(format!("{seq}|{prev}|{op}|{pay_b64}").as_bytes()));
                if !ct_eq(calc.as_bytes(), hash.as_bytes()) {
                    return Err(format!("WAL tamper detected at seq {seq}"));
                }
                let pay_bytes = base64url_decode(pay_b64)?;
                let pay_str = String::from_utf8_lossy(&pay_bytes).to_string();
                st.apply_wal_op(op, &pay_str)?;
                st.seq = seq;
                st.head_hash = hash.to_string();
            }
        } else {
            st.ensure_channel_opts("general", "Shared human + AI agent collaboration", false, 0)?;
            st.ensure_channel_opts("engineering", "Build, deploy, and PQC audits", false, 0)?;
            st.ensure_channel_opts("agent-ops", "Autonomous Korus agent alerts", true, 0)?;
            st.set_presence("human", "online", "human", "Workspace Owner")?;
            st.set_presence("agent-1", "thinking", "agent", "Korus Security & Dev Agent")?;
        }
        Ok(st)
    }

    fn append_op(&mut self, op: &str, fields: &[&str]) -> Result<(), String> {
        let mut encoded_fields = Vec::with_capacity(fields.len());
        for f in fields {
            encoded_fields.push(base64url_encode(f.as_bytes()));
        }
        let pay_joined = encoded_fields.join(":");
        let pay_b64 = base64url_encode(pay_joined.as_bytes());
        let next_seq = self.seq + 1;
        let core = format!("{next_seq}|{}|{op}|{pay_b64}", self.head_hash);
        let entry_hash = hex_encode(&sha256(core.as_bytes()));
        let line = format!("{next_seq}|{}|{entry_hash}|{op}|{pay_b64}\n", self.head_hash);

        let mut f = OpenOptions::new()
            .create(true)
            .append(true)
            .open(wal_path(&self.workspace_dir))
            .map_err(|e| format!("open WAL failed: {e}"))?;
        f.write_all(line.as_bytes()).map_err(|e| format!("write WAL failed: {e}"))?;
        f.sync_all().map_err(|e| format!("fsync WAL failed: {e}"))?;

        self.apply_wal_op(op, &pay_joined)?;
        self.seq = next_seq;
        self.head_hash = entry_hash;
        Ok(())
    }

    fn decode_fields(pay_joined: &str) -> Result<Vec<String>, String> {
        let mut out = Vec::new();
        for part in pay_joined.split(':') {
            let b = base64url_decode(part)?;
            out.push(String::from_utf8_lossy(&b).to_string());
        }
        Ok(out)
    }

    fn apply_wal_op(&mut self, op: &str, pay_joined: &str) -> Result<(), String> {
        let f = Self::decode_fields(pay_joined)?;
        match op {
            "CHAN" if f.len() >= 3 => {
                let ts: u64 = f[2].parse().unwrap_or(0);
                let is_priv = f.get(3).map(|s| s == "1").unwrap_or(false);
                self.channels.entry(f[0].clone()).or_insert(ChannelInfo {
                    name: f[0].clone(),
                    topic: f[1].clone(),
                    is_private: is_priv,
                    starred: false,
                    created_ts: ts,
                });
            }
            "CHAN_STAR" if f.len() >= 2 => {
                if let Some(ch) = self.channels.get_mut(&f[0]) {
                    ch.starred = f[1] == "1";
                }
            }
            "MSG" if f.len() >= 7 => {
                let id = self.next_msg_id;
                self.next_msg_id += 1;
                let thread_id: u64 = f[1].parse().unwrap_or(0);
                let ts: u64 = f[4].parse().unwrap_or(0);
                let flagged = f[5] == "1";
                let encrypted = f[6] == "1";
                let channel = f[0].clone();
                let sender = f[2].clone();
                let body = f[3].clone();

                let mut seen = BTreeSet::new();
                for word in body.split(|c: char| c.is_whitespace() || matches!(c, ',' | ';' | ':' | '!')) {
                    if let Some(target) = word.strip_prefix('@') {
                        let clean = sanitize_slug(target).replace(':', "_");
                        if !clean.is_empty() && clean != sender && seen.insert(clean.clone()) {
                            let nid = self.next_notif_id;
                            self.next_notif_id += 1;
                            self.notifications.push(NotificationItem {
                                id: nid,
                                target: clean,
                                channel: channel.clone(),
                                message_id: id,
                                summary: format!("@{sender} in #{channel}: {}", body.chars().take(60).collect::<String>()),
                                read: false,
                                ts,
                            });
                        }
                    }
                }
                if let Some(dm_rest) = channel.strip_prefix("dm:") {
                    for peer in dm_rest.split(':') {
                        if !peer.is_empty() && peer != sender && seen.insert(peer.to_string()) {
                            let nid = self.next_notif_id;
                            self.next_notif_id += 1;
                            self.notifications.push(NotificationItem {
                                id: nid,
                                target: peer.to_string(),
                                channel: channel.clone(),
                                message_id: id,
                                summary: format!("DM from {sender}"),
                                read: false,
                                ts,
                            });
                        }
                    }
                }

                self.messages.push(Message {
                    id,
                    channel,
                    thread_id,
                    sender,
                    body,
                    ts,
                    flagged_injection: flagged,
                    encrypted,
                    pinned: false,
                    edited: false,
                    deleted: false,
                    reactions: BTreeMap::new(),
                });
            }
            "MSG_EDIT" if f.len() >= 2 => {
                let mid: u64 = f[0].parse().unwrap_or(0);
                if let Some(m) = self.messages.iter_mut().find(|m| m.id == mid) {
                    m.body = f[1].clone();
                    m.edited = true;
                }
            }
            "MSG_DEL" if !f.is_empty() => {
                let mid: u64 = f[0].parse().unwrap_or(0);
                if let Some(m) = self.messages.iter_mut().find(|m| m.id == mid) {
                    m.deleted = true;
                    m.body = "[message deleted]".into();
                }
            }
            "REACT" if f.len() >= 3 => {
                let mid: u64 = f[0].parse().unwrap_or(0);
                let emoji = &f[1];
                let user = &f[2];
                if let Some(m) = self.messages.iter_mut().find(|m| m.id == mid) {
                    let list = m.reactions.entry(emoji.clone()).or_default();
                    if let Some(pos) = list.iter().position(|u| u == user) {
                        list.remove(pos);
                        if list.is_empty() {
                            m.reactions.remove(emoji);
                        }
                    } else {
                        list.push(user.clone());
                    }
                }
            }
            "PIN" if f.len() >= 2 => {
                let mid: u64 = f[0].parse().unwrap_or(0);
                if let Some(m) = self.messages.iter_mut().find(|m| m.id == mid) {
                    m.pinned = f[1] == "1";
                }
            }
            "POLL_NEW" if f.len() >= 5 => {
                let id = self.next_poll_id;
                self.next_poll_id += 1;
                let opts: Vec<String> = f[2]
                    .split(";;")
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty())
                    .collect();
                self.polls.push(PollItem {
                    id,
                    channel: f[0].clone(),
                    question: f[1].clone(),
                    options: opts,
                    votes: BTreeMap::new(),
                    creator: f[3].clone(),
                    ts: f[4].parse().unwrap_or(0),
                });
            }
            "POLL_VOTE" if f.len() >= 3 => {
                let pid: u64 = f[0].parse().unwrap_or(0);
                let opt_idx: usize = f[1].parse().unwrap_or(0);
                let voter = &f[2];
                if let Some(p) = self.polls.iter_mut().find(|p| p.id == pid) {
                    for vs in p.votes.values_mut() {
                        vs.retain(|u| u != voter);
                    }
                    p.votes.entry(opt_idx).or_default().push(voter.clone());
                }
            }
            "CANVAS" if f.len() >= 2 => {
                self.canvases.insert(f[0].clone(), f[1].clone());
            }
            "PRESENCE" if f.len() >= 5 => {
                self.presence.insert(
                    f[0].clone(),
                    PresenceInfo {
                        name: f[0].clone(),
                        status: f[1].clone(),
                        role: f[2].clone(),
                        note: f[3].clone(),
                        last_seen: f[4].parse().unwrap_or(0),
                    },
                );
            }
            "AUTO_NEW" if f.len() >= 3 => {
                let id = self.next_auto_id;
                self.next_auto_id += 1;
                self.automations.push(AutomationRule {
                    id,
                    channel: f[0].clone(),
                    keyword: f[1].clone(),
                    assignee: f[2].clone(),
                });
            }
            "TASK_NEW" if f.len() >= 4 => {
                let id = self.next_task_id;
                self.next_task_id += 1;
                let prio = f.get(4).cloned().unwrap_or_else(|| "MED".into());
                self.tasks.push(TaskItem {
                    id,
                    title: f[0].clone(),
                    assignee: f[1].clone(),
                    priority: prio,
                    status: "OPEN".into(),
                    created_by: f[2].clone(),
                    ts: f[3].parse().unwrap_or(0),
                });
            }
            "TASK_ASSIGN" if f.len() >= 2 => {
                let tid: u64 = f[0].parse().unwrap_or(0);
                if let Some(t) = self.tasks.iter_mut().find(|t| t.id == tid) {
                    t.assignee = f[1].clone();
                }
            }
            "TASK_STATUS" if f.len() >= 2 => {
                let tid: u64 = f[0].parse().unwrap_or(0);
                if let Some(t) = self.tasks.iter_mut().find(|t| t.id == tid) {
                    t.status = f[1].clone();
                }
            }
            "TASK_DONE" if !f.is_empty() => {
                let tid: u64 = f[0].parse().unwrap_or(0);
                if let Some(t) = self.tasks.iter_mut().find(|t| t.id == tid) {
                    t.status = "DONE".into();
                }
            }
            "DEC_NEW" if f.len() >= 4 => {
                let id = self.next_dec_id;
                self.next_dec_id += 1;
                self.decisions.push(DecisionItem {
                    id,
                    title: f[0].clone(),
                    proposer: f[1].clone(),
                    quorum: f[2].parse().unwrap_or(1).max(1),
                    yes_voters: Vec::new(),
                    no_voters: Vec::new(),
                    status: "OPEN".into(),
                    pq_receipt: String::new(),
                    ts: f[3].parse().unwrap_or(0),
                });
            }
            "DEC_VOTE" if f.len() >= 4 => {
                let did: u64 = f[0].parse().unwrap_or(0);
                let voter = &f[1];
                let approve = f[2] == "yes";
                let receipt = &f[3];
                if let Some(d) = self.decisions.iter_mut().find(|d| d.id == did) {
                    if approve {
                        if !d.yes_voters.contains(voter) {
                            d.yes_voters.push(voter.clone());
                        }
                        if d.yes_voters.len() >= d.quorum {
                            d.status = "APPROVED".into();
                            if !receipt.is_empty() {
                                d.pq_receipt = receipt.clone();
                            }
                        }
                    } else {
                        if !d.no_voters.contains(voter) {
                            d.no_voters.push(voter.clone());
                        }
                        if d.no_voters.len() >= d.quorum {
                            d.status = "REJECTED".into();
                        }
                    }
                }
            }
            "FILE" if f.len() >= 6 => {
                self.files.push(FileEntry {
                    name: f[0].clone(),
                    channel: f[1].clone(),
                    uploader: f[2].clone(),
                    size_bytes: f[3].parse().unwrap_or(0),
                    sha256_hex: f[4].clone(),
                    ts: f[5].parse().unwrap_or(0),
                });
            }
            "ACK_NOTIF" if !f.is_empty() => {
                let target = &f[0];
                for n in &mut self.notifications {
                    if n.target == *target {
                        n.read = true;
                    }
                }
            }
            _ => {}
        }
        Ok(())
    }

    pub fn ensure_channel(&mut self, name: &str, topic: &str, ts: u64) -> Result<String, String> {
        self.ensure_channel_opts(name, topic, false, ts)
    }

    pub fn ensure_channel_opts(
        &mut self,
        name: &str,
        topic: &str,
        is_private: bool,
        ts: u64,
    ) -> Result<String, String> {
        let slug = sanitize_slug(name);
        if !self.channels.contains_key(&slug) {
            let eff_ts = if ts == 0 { now_unix_secs() } else { ts };
            self.append_op(
                "CHAN",
                &[&slug, topic, &eff_ts.to_string(), if is_private { "1" } else { "0" }],
            )?;
        }
        Ok(slug)
    }

    pub fn star_channel(&mut self, name: &str, starred: bool) -> Result<(), String> {
        let slug = sanitize_slug(name);
        if !self.channels.contains_key(&slug) {
            return Err(format!("channel `{slug}` not found"));
        }
        self.append_op("CHAN_STAR", &[&slug, if starred { "1" } else { "0" }])
    }

    pub fn post_message(
        &mut self,
        channel: &str,
        thread_id: u64,
        sender: &str,
        raw_body: &str,
    ) -> Result<Message, String> {
        let ch = if channel.starts_with("dm:") {
            self.ensure_channel_opts(channel, "Direct Message", true, 0)?
        } else {
            self.ensure_channel(channel, "Discussion", 0)?
        };
        let clean_sender = sanitize_slug(sender);
        let trimmed = raw_body.trim();

        // Handle Slack-style slash commands right inside post_message
        if let Some(rest) = trimmed.strip_prefix("/task ") {
            let (title, who) = rest.split_once('@').unwrap_or((rest, "agent-1"));
            let tk = self.create_task_with_prio(title.trim(), who.trim(), &clean_sender, "MED")?;
            return self.post_plain_message(&ch, thread_id, &clean_sender, &format!("Created Task #{} [{}]: {} (@{})", tk.id, tk.priority, tk.title, tk.assignee));
        }
        if let Some(rest) = trimmed.strip_prefix("/poll ") {
            let parts: Vec<&str> = rest.split('|').map(|s| s.trim()).filter(|s| !s.is_empty()).collect();
            if parts.len() >= 2 {
                let opts: Vec<String> = parts[1..].iter().map(|s| s.to_string()).collect();
                let p = self.create_poll(&ch, parts[0], &opts, &clean_sender)?;
                return self.post_plain_message(&ch, thread_id, &clean_sender, &format!("Started Poll #{}: {}", p.id, p.question));
            }
        }
        if let Some(rest) = trimmed.strip_prefix("/status ") {
            let st_val = rest.trim();
            self.set_presence(&clean_sender, st_val, "user", "via /status")?;
            return self.post_plain_message(&ch, thread_id, &clean_sender, &format!("updated status -> {st_val}"));
        }

        let msg = self.post_plain_message(&ch, thread_id, &clean_sender, trimmed)?;

        // Fire matching workflow automations
        let matching: Vec<(String, String)> = self
            .automations
            .iter()
            .filter(|a| (a.channel == "*" || a.channel == ch) && trimmed.to_ascii_lowercase().contains(&a.keyword.to_ascii_lowercase()))
            .map(|a| (a.keyword.clone(), a.assignee.clone()))
            .collect();
        for (kw, who) in matching {
            let _ = self.create_task_with_prio(&format!("Auto[{kw}]: {}", msg.body.chars().take(48).collect::<String>()), &who, "workflow-bot", "HIGH");
        }
        Ok(msg)
    }

    fn post_plain_message(
        &mut self,
        ch: &str,
        thread_id: u64,
        clean_sender: &str,
        raw_body: &str,
    ) -> Result<Message, String> {
        let scrubbed = scrub_secrets(raw_body);
        let inj = detect_prompt_injection(&scrubbed);
        let ts = now_unix_secs();
        self.append_op(
            "MSG",
            &[
                ch,
                &thread_id.to_string(),
                clean_sender,
                &scrubbed,
                &ts.to_string(),
                if inj { "1" } else { "0" },
                "0",
            ],
        )?;
        Ok(self.messages.last().unwrap().clone())
    }

    pub fn edit_message(&mut self, msg_id: u64, new_body: &str) -> Result<(), String> {
        if !self.messages.iter().any(|m| m.id == msg_id) {
            return Err(format!("message #{msg_id} not found"));
        }
        let scrubbed = scrub_secrets(new_body.trim());
        self.append_op("MSG_EDIT", &[&msg_id.to_string(), &scrubbed])
    }

    pub fn delete_message(&mut self, msg_id: u64) -> Result<(), String> {
        if !self.messages.iter().any(|m| m.id == msg_id) {
            return Err(format!("message #{msg_id} not found"));
        }
        self.append_op("MSG_DEL", &[&msg_id.to_string()])
    }

    pub fn toggle_reaction(&mut self, msg_id: u64, emoji: &str, user: &str) -> Result<(), String> {
        if !self.messages.iter().any(|m| m.id == msg_id) {
            return Err(format!("message #{msg_id} not found"));
        }
        self.append_op("REACT", &[&msg_id.to_string(), emoji.trim(), &sanitize_slug(user)])
    }

    pub fn set_pin(&mut self, msg_id: u64, pinned: bool) -> Result<(), String> {
        if !self.messages.iter().any(|m| m.id == msg_id) {
            return Err(format!("message #{msg_id} not found"));
        }
        self.append_op("PIN", &[&msg_id.to_string(), if pinned { "1" } else { "0" }])
    }

    pub fn send_dm(&mut self, from: &str, to: &str, body: &str) -> Result<Message, String> {
        let ch = dm_channel_name(from, to);
        self.ensure_channel_opts(&ch, "Direct Message", true, 0)?;
        let clean_sender = sanitize_slug(from);
        self.post_plain_message(&ch, 0, &clean_sender, body.trim())
    }

    pub fn create_poll(
        &mut self,
        channel: &str,
        question: &str,
        options: &[String],
        creator: &str,
    ) -> Result<PollItem, String> {
        let ch = self.ensure_channel(channel, "Discussion", 0)?;
        let joined = options.join(";;");
        let ts = now_unix_secs();
        self.append_op("POLL_NEW", &[&ch, question.trim(), &joined, &sanitize_slug(creator), &ts.to_string()])?;
        Ok(self.polls.last().unwrap().clone())
    }

    pub fn vote_poll(&mut self, poll_id: u64, option_idx: usize, voter: &str) -> Result<PollItem, String> {
        if !self.polls.iter().any(|p| p.id == poll_id) {
            return Err(format!("poll #{poll_id} not found"));
        }
        self.append_op("POLL_VOTE", &[&poll_id.to_string(), &option_idx.to_string(), &sanitize_slug(voter)])?;
        Ok(self.polls.iter().find(|p| p.id == poll_id).unwrap().clone())
    }

    pub fn update_canvas(&mut self, channel: &str, markdown: &str) -> Result<(), String> {
        let ch = self.ensure_channel(channel, "Discussion", 0)?;
        self.append_op("CANVAS", &[&ch, markdown])
    }

    pub fn set_presence(&mut self, name: &str, status: &str, role: &str, note: &str) -> Result<(), String> {
        let ts = now_unix_secs();
        self.append_op("PRESENCE", &[&sanitize_slug(name), status.trim(), role.trim(), note.trim(), &ts.to_string()])
    }

    pub fn add_automation(&mut self, channel: &str, keyword: &str, assignee: &str) -> Result<AutomationRule, String> {
        let ch = if channel.trim() == "*" { "*".to_string() } else { sanitize_slug(channel) };
        self.append_op("AUTO_NEW", &[&ch, keyword.trim(), &sanitize_slug(assignee)])?;
        Ok(self.automations.last().unwrap().clone())
    }

    #[allow(dead_code)]
    pub fn create_task(&mut self, title: &str, assignee: &str, created_by: &str) -> Result<TaskItem, String> {
        self.create_task_with_prio(title, assignee, created_by, "MED")
    }

    pub fn create_task_with_prio(
        &mut self,
        title: &str,
        assignee: &str,
        created_by: &str,
        prio: &str,
    ) -> Result<TaskItem, String> {
        let ts = now_unix_secs();
        self.append_op(
            "TASK_NEW",
            &[title.trim(), &sanitize_slug(assignee), &sanitize_slug(created_by), &ts.to_string(), prio.trim()],
        )?;
        Ok(self.tasks.last().unwrap().clone())
    }

    pub fn set_task_status(&mut self, task_id: u64, status: &str) -> Result<TaskItem, String> {
        if !self.tasks.iter().any(|t| t.id == task_id) {
            return Err(format!("task #{task_id} not found"));
        }
        let st_norm = match status.trim().to_ascii_uppercase().as_str() {
            "IN_PROGRESS" | "DOING" => "IN_PROGRESS",
            "DONE" => "DONE",
            _ => "OPEN",
        };
        self.append_op("TASK_STATUS", &[&task_id.to_string(), st_norm])?;
        Ok(self.tasks.iter().find(|t| t.id == task_id).unwrap().clone())
    }

    pub fn complete_task(&mut self, task_id: u64) -> Result<TaskItem, String> {
        self.set_task_status(task_id, "DONE")
    }

    pub fn assign_task(&mut self, task_id: u64, assignee: &str) -> Result<TaskItem, String> {
        if !self.tasks.iter().any(|t| t.id == task_id) {
            return Err(format!("task #{task_id} not found"));
        }
        self.append_op("TASK_ASSIGN", &[&task_id.to_string(), &sanitize_slug(assignee)])?;
        Ok(self.tasks.iter().find(|t| t.id == task_id).unwrap().clone())
    }

    pub fn propose_decision(&mut self, title: &str, proposer: &str, quorum: usize) -> Result<DecisionItem, String> {
        let ts = now_unix_secs();
        self.append_op(
            "DEC_NEW",
            &[title.trim(), &sanitize_slug(proposer), &quorum.max(1).to_string(), &ts.to_string()],
        )?;
        Ok(self.decisions.last().unwrap().clone())
    }

    pub fn vote_decision(
        &mut self,
        decision_id: u64,
        voter: &str,
        approve: bool,
        pq_seed: Option<&str>,
    ) -> Result<DecisionItem, String> {
        let dec = self
            .decisions
            .iter()
            .find(|d| d.id == decision_id)
            .cloned()
            .ok_or_else(|| format!("decision #{decision_id} not found"))?;
        let clean_voter = sanitize_slug(voter);
        let will_approve = approve && !dec.yes_voters.contains(&clean_voter) && (dec.yes_voters.len() + 1 >= dec.quorum);
        let receipt = if will_approve {
            if let Some(seed) = pq_seed.filter(|s| !s.trim().is_empty()) {
                pqc::pq_receipt_issue(
                    seed,
                    "DECISION",
                    &format!("korboard://decision/{decision_id}"),
                    200,
                    &dec.title,
                )?
            } else {
                String::new()
            }
        } else {
            String::new()
        };
        self.append_op(
            "DEC_VOTE",
            &[
                &decision_id.to_string(),
                &clean_voter,
                if approve { "yes" } else { "no" },
                &receipt,
            ],
        )?;
        Ok(self.decisions.iter().find(|d| d.id == decision_id).unwrap().clone())
    }

    pub fn attach_file(
        &mut self,
        channel: &str,
        uploader: &str,
        filename: &str,
        bytes: &[u8],
    ) -> Result<FileEntry, String> {
        let safe_name = sanitize_attachment_name(filename)?;
        let fdir = files_dir(&self.workspace_dir);
        fs::create_dir_all(&fdir).map_err(|e| format!("create files dir failed: {e}"))?;
        let dest = PathBuf::from(format!("{}/{}", fdir.display(), safe_name));
        fs::write(&dest, bytes).map_err(|e| format!("write file failed: {e}"))?;
        let digest = hex_encode(&sha256(bytes));
        let ts = now_unix_secs();
        self.append_op(
            "FILE",
            &[
                &safe_name,
                &sanitize_slug(channel),
                &sanitize_slug(uploader),
                &bytes.len().to_string(),
                &digest,
                &ts.to_string(),
            ],
        )?;
        Ok(self.files.last().unwrap().clone())
    }

    pub fn read_attachment(&self, filename: &str) -> Result<(String, Vec<u8>), String> {
        let safe = sanitize_attachment_name(filename)?;
        let src = PathBuf::from(format!("{}/{}", files_dir(&self.workspace_dir).display(), safe));
        let bytes = fs::read(&src).map_err(|e| format!("file `{safe}` not found: {e}"))?;
        Ok((safe, bytes))
    }

    pub fn ack_notifications(&mut self, target: &str) -> Result<(), String> {
        self.append_op("ACK_NOTIF", &[&sanitize_slug(target)])
    }

    pub fn search(&self, query: &str) -> Vec<&Message> {
        let q = query.trim().to_ascii_lowercase();
        self.messages
            .iter()
            .filter(|m| !m.deleted && (m.body.to_ascii_lowercase().contains(&q) || m.sender.to_ascii_lowercase().contains(&q)))
            .collect()
    }
}

pub fn verify_wal_ledger(dir: &Path) -> Result<(usize, String), String> {
    let st = BoardState::open(dir)?;
    Ok((st.seq as usize, st.head_hash))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    #[test]
    fn board_wal_channels_threads_dms_reactions_polls_canvas_kanban_pqc_work() {
        let ts = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
        let dir = PathBuf::from(format!("{}/korboard_unit_{ts}", std::env::temp_dir().display()));
        {
            let mut st = BoardState::open(&dir).unwrap();
            st.add_automation("engineering", "urgent", "agent-1").unwrap();
            let m1 = st
                .post_message("engineering", 0, "alice", "Hello @agent-1 urgent token sk-12345678")
                .unwrap();
            assert!(m1.body.contains("[TOKEN_REDACTED]"));
            assert_eq!(st.tasks.len(), 1); // Triggered automation rule!

            st.toggle_reaction(m1.id, "rocket", "bob").unwrap();
            st.set_pin(m1.id, true).unwrap();
            st.edit_message(m1.id, "Edited urgent msg @agent-1").unwrap();
            let m2 = st.post_message("engineering", m1.id, "agent-1", "On it!").unwrap();
            assert_eq!(m2.thread_id, m1.id);

            let p = st.create_poll("engineering", "Deploy tonight?", &["Yes".into(), "Wait".into()], "alice").unwrap();
            let pv = st.vote_poll(p.id, 0, "bob").unwrap();
            assert_eq!(pv.votes.get(&0).unwrap().len(), 1);

            st.update_canvas("engineering", "# Release Plan\n- Ship v0.2").unwrap();
            st.set_task_status(1, "IN_PROGRESS").unwrap();
            st.complete_task(1).unwrap();

            let d = st.propose_decision("Ship KorBoard v0.2", "alice", 2).unwrap();
            st.vote_decision(d.id, "alice", true, Some("dec-pqc-seed")).unwrap();
            let approved = st.vote_decision(d.id, "bob", true, Some("dec-pqc-seed")).unwrap();
            assert_eq!(approved.status, "APPROVED");
            assert!(pqc::pq_receipt_verify(&approved.pq_receipt).unwrap().starts_with("DECISION|korboard://decision/"));

            assert!(st.attach_file("engineering", "alice", "../../etc/passwd", b"x").is_err());
            assert!(st.attach_file("engineering", "alice", "CON.txt", b"x").is_err());
            st.attach_file("engineering", "alice", "design.txt", b"korboard spec").unwrap();
            let (fnm, fbytes) = st.read_attachment("design.txt").unwrap();
            assert_eq!(fnm, "design.txt");
            assert_eq!(fbytes, b"korboard spec");
        }
        let reloaded = BoardState::open(&dir).unwrap();
        assert!(reloaded.messages[0].pinned);
        assert!(reloaded.messages[0].edited);
        assert_eq!(reloaded.messages[0].reactions.get("rocket").unwrap().len(), 1);
        assert_eq!(reloaded.canvases.get("engineering").unwrap(), "# Release Plan\n- Ship v0.2");
        assert_eq!(reloaded.tasks[0].status, "DONE");
        assert_eq!(reloaded.decisions[0].status, "APPROVED");

        let wp = wal_path(&dir);
        let mut raw = fs::read_to_string(&wp).unwrap();
        raw.push_str("999|dead|beef|MSG|bad\n");
        fs::write(&wp, raw).unwrap();
        assert!(BoardState::open(&dir).is_err());
        let _ = fs::remove_dir_all(&dir);
    }
}
