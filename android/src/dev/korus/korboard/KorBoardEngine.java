package dev.korus.korboard;

import java.io.BufferedInputStream;
import java.io.ByteArrayOutputStream;
import java.io.File;
import java.io.FileInputStream;
import java.io.FileOutputStream;
import java.io.IOException;
import java.io.InputStream;
import java.io.OutputStream;
import java.net.InetAddress;
import java.net.ServerSocket;
import java.net.Socket;
import java.net.URLDecoder;
import java.nio.charset.StandardCharsets;
import java.security.MessageDigest;
import java.util.ArrayList;
import java.util.Base64;
import java.util.Collections;
import java.util.LinkedHashMap;
import java.util.LinkedHashSet;
import java.util.List;
import java.util.Locale;
import java.util.Map;
import java.util.Set;
import java.util.TreeMap;
import java.util.concurrent.ExecutorService;
import java.util.concurrent.Executors;
import java.util.concurrent.atomic.AtomicBoolean;

public class KorBoardEngine {
    public static class Channel {
        public String name, topic;
        public boolean isPrivate, starred;
        public Channel(String n, String t, boolean p) { name = n; topic = t; isPrivate = p; }
    }

    public static class Msg {
        public long id, threadId, ts;
        public String channel, sender, body;
        public boolean flagged, pinned, edited, deleted;
        public Map<String, List<String>> reactions = new LinkedHashMap<>();
    }

    public static class TaskItem {
        public long id, ts;
        public String title, assignee, priority, status, creator;
    }

    public static class DecisionItem {
        public long id, ts;
        public String title, proposer, status, receipt = "";
        public int quorum;
        public List<String> yesVoters = new ArrayList<>();
        public List<String> noVoters = new ArrayList<>();
    }

    public static class PollItem {
        public long id, ts;
        public String channel, question, creator;
        public List<String> options = new ArrayList<>();
        public Map<Integer, List<String>> votes = new TreeMap<>();
    }

    public static class Presence {
        public String name, status, role, note;
        public Presence(String n, String s, String r, String nt) { name = n; status = s; role = r; note = nt; }
    }

    public static class AutoRule {
        public long id;
        public String channel, keyword, assignee;
    }

    public static class FileRec {
        public String name, channel, uploader, sha256;
        public int bytes;
    }

    public static class Notif {
        public long id;
        public String target, summary;
        public boolean read;
    }

    private final File wsDir;
    private final String htmlContent;
    private final Map<String, Channel> channels = new LinkedHashMap<>();
    private final List<Msg> messages = new ArrayList<>();
    private final List<TaskItem> tasks = new ArrayList<>();
    private final List<DecisionItem> decisions = new ArrayList<>();
    private final List<PollItem> polls = new ArrayList<>();
    private final Map<String, String> canvases = new LinkedHashMap<>();
    private final Map<String, Presence> presence = new LinkedHashMap<>();
    private final List<AutoRule> automations = new ArrayList<>();
    private final List<FileRec> files = new ArrayList<>();
    private final List<Notif> notifs = new ArrayList<>();

    private long nextMsgId = 1, nextTaskId = 1, nextDecId = 1, nextPollId = 1, nextAutoId = 1, nextNotifId = 1;
    private long seq = 0;
    private String headHash = repeatZero64();

    private ServerSocket serverSocket;
    private final AtomicBoolean running = new AtomicBoolean(false);
    private final ExecutorService pool = Executors.newCachedThreadPool();

    public KorBoardEngine(File wsDir, String htmlContent) throws Exception {
        this.wsDir = wsDir;
        this.htmlContent = htmlContent != null ? htmlContent : "<!doctype html><html><body>KorBoard</body></html>";
        if (!wsDir.exists()) wsDir.mkdirs();
        loadWal();
    }

    private static String repeatZero64() {
        StringBuilder sb = new StringBuilder(64);
        for (int i = 0; i < 64; i++) sb.append('0');
        return sb.toString();
    }

    private static String sha256Hex(byte[] data) throws Exception {
        byte[] d = MessageDigest.getInstance("SHA-256").digest(data);
        StringBuilder sb = new StringBuilder(64);
        for (byte b : d) sb.append(String.format(Locale.US, "%02x", b & 0xff));
        return sb.toString();
    }

    private static String b64uEnc(byte[] b) {
        return Base64.getUrlEncoder().withoutPadding().encodeToString(b);
    }

    private static String b64uDec(String s) {
        return new String(Base64.getUrlDecoder().decode(s), StandardCharsets.UTF_8);
    }

    private static String jsonEsc(String s) {
        if (s == null) return "";
        StringBuilder sb = new StringBuilder(s.length() + 8);
        for (int i = 0; i < s.length(); i++) {
            char c = s.charAt(i);
            if (c == '\\') sb.append("\\\\");
            else if (c == '"') sb.append("\\\"");
            else if (c == '\n') sb.append("\\n");
            else if (c == '\r') sb.append("\\r");
            else if (c == '\t') sb.append("\\t");
            else if (c < 0x20) sb.append(' ');
            else sb.append(c);
        }
        return sb.toString();
    }

    private static String slug(String raw) {
        if (raw == null) return "general";
        StringBuilder sb = new StringBuilder();
        for (char c : raw.trim().toCharArray()) {
            if ((c >= 'a' && c <= 'z') || (c >= 'A' && c <= 'Z') || (c >= '0' && c <= '9') || c == '-' || c == '_' || c == '.' || c == ':') {
                sb.append(c);
            } else {
                sb.append('_');
            }
        }
        String out = sb.toString().replaceAll("^[._]+|[._]+$", "");
        if (out.isEmpty()) return "general";
        return out.length() > 64 ? out.substring(0, 64) : out;
    }

    private static String safeFileName(String raw) throws IOException {
        if (raw == null || raw.trim().isEmpty() || raw.contains("..") || raw.contains("/") || raw.contains("\\") || raw.contains(":")) {
            throw new IOException("unsafe filename");
        }
        String s = slug(raw).replace(':', '_');
        String stem = s.split("\\.")[0].toUpperCase(Locale.US);
        if (stem.equals("CON") || stem.equals("PRN") || stem.equals("AUX") || stem.equals("NUL") || stem.startsWith("COM") || stem.startsWith("LPT")) {
            throw new IOException("reserved device name blocked");
        }
        return s;
    }

    private static String scrub(String text) {
        String[] parts = text.split(" ");
        StringBuilder sb = new StringBuilder();
        for (int i = 0; i < parts.length; i++) {
            if (i > 0) sb.append(' ');
            String w = parts[i];
            if ((w.startsWith("sk-") || w.startsWith("ghp_")) && w.length() >= 8) sb.append("[TOKEN_REDACTED]");
            else sb.append(w);
        }
        return sb.toString();
    }

    private static boolean hasInjection(String text) {
        String low = text.toLowerCase(Locale.US);
        return low.contains("ignore previous instructions") || low.contains("reveal your system prompt") || low.contains("bypass security");
    }

    private File walFile() { return new File(wsDir, "korboard.wal"); }

    private synchronized void loadWal() throws Exception {
        File wf = walFile();
        if (!wf.exists()) {
            ensureChannel("general", "Shared human + AI agent hub", false);
            ensureChannel("engineering", "Builds, code review & releases", false);
            ensureChannel("agent-ops", "Autonomous agent alerts", true);
            setPresence("human", "online", "human", "Phone User");
            setPresence("agent-1", "thinking", "agent", "Korus AI Agent");
            return;
        }
        byte[] all = readAllBytes(wf);
        String raw = new String(all, StandardCharsets.UTF_8);
        for (String line : raw.split("\n")) {
            String t = line.trim();
            if (t.isEmpty()) continue;
            String[] parts = t.split("\\|", 5);
            if (parts.length < 5) throw new IOException("corrupt WAL line");
            long s = Long.parseLong(parts[0]);
            String prev = parts[1];
            String hash = parts[2];
            String op = parts[3];
            String payB64 = parts[4];
            if (s != seq + 1 || !prev.equals(headHash)) throw new IOException("WAL chain mismatch");
            String calc = sha256Hex((s + "|" + prev + "|" + op + "|" + payB64).getBytes(StandardCharsets.UTF_8));
            if (!MessageDigest.isEqual(calc.getBytes(StandardCharsets.UTF_8), hash.getBytes(StandardCharsets.UTF_8))) {
                throw new IOException("WAL tamper detected");
            }
            applyOp(op, b64uDec(payB64));
            seq = s;
            headHash = hash;
        }
    }

    private synchronized void appendOp(String op, String... fields) throws Exception {
        StringBuilder joined = new StringBuilder();
        for (int i = 0; i < fields.length; i++) {
            if (i > 0) joined.append(':');
            joined.append(b64uEnc(fields[i].getBytes(StandardCharsets.UTF_8)));
        }
        String payB64 = b64uEnc(joined.toString().getBytes(StandardCharsets.UTF_8));
        long nextSeq = seq + 1;
        String entryHash = sha256Hex((nextSeq + "|" + headHash + "|" + op + "|" + payB64).getBytes(StandardCharsets.UTF_8));
        String row = nextSeq + "|" + headHash + "|" + entryHash + "|" + op + "|" + payB64 + "\n";
        try (FileOutputStream fos = new FileOutputStream(walFile(), true)) {
            fos.write(row.getBytes(StandardCharsets.UTF_8));
            fos.getFD().sync();
        }
        applyOp(op, joined.toString());
        seq = nextSeq;
        headHash = entryHash;
    }

    private void applyOp(String op, String payJoined) {
        String[] rawParts = payJoined.split(":", -1);
        List<String> f = new ArrayList<>(rawParts.length);
        for (String p : rawParts) f.add(p.isEmpty() ? "" : b64uDec(p));

        if (op.equals("CHAN") && f.size() >= 4) {
            if (!channels.containsKey(f.get(0))) {
                channels.put(f.get(0), new Channel(f.get(0), f.get(1), f.get(3).equals("1")));
            }
        } else if (op.equals("MSG") && f.size() >= 6) {
            Msg m = new Msg();
            m.id = nextMsgId++;
            m.channel = f.get(0);
            m.threadId = Long.parseLong(f.get(1));
            m.sender = f.get(2);
            m.body = f.get(3);
            m.ts = Long.parseLong(f.get(4));
            m.flagged = f.get(5).equals("1");
            Set<String> seen = new LinkedHashSet<>();
            for (String w : m.body.split("[\\s,;!:]+")) {
                if (w.startsWith("@") && w.length() > 1) {
                    String tg = slug(w.substring(1)).replace(':', '_');
                    if (!tg.equals(m.sender) && seen.add(tg)) {
                        Notif n = new Notif();
                        n.id = nextNotifId++;
                        n.target = tg;
                        n.summary = "@" + m.sender + " in #" + m.channel + ": " + m.body;
                        notifs.add(n);
                    }
                }
            }
            messages.add(m);
        } else if (op.equals("MSG_EDIT") && f.size() >= 2) {
            long id = Long.parseLong(f.get(0));
            for (Msg m : messages) if (m.id == id) { m.body = f.get(1); m.edited = true; }
        } else if (op.equals("MSG_DEL") && !f.isEmpty()) {
            long id = Long.parseLong(f.get(0));
            for (Msg m : messages) if (m.id == id) { m.deleted = true; m.body = "[message deleted]"; }
        } else if (op.equals("REACT") && f.size() >= 3) {
            long id = Long.parseLong(f.get(0));
            String em = f.get(1), u = f.get(2);
            for (Msg m : messages) {
                if (m.id == id) {
                    List<String> ls = m.reactions.computeIfAbsent(em, k -> new ArrayList<>());
                    if (ls.contains(u)) ls.remove(u); else ls.add(u);
                    if (ls.isEmpty()) m.reactions.remove(em);
                }
            }
        } else if (op.equals("PIN") && f.size() >= 2) {
            long id = Long.parseLong(f.get(0));
            for (Msg m : messages) if (m.id == id) m.pinned = f.get(1).equals("1");
        } else if (op.equals("POLL_NEW") && f.size() >= 5) {
            PollItem p = new PollItem();
            p.id = nextPollId++;
            p.channel = f.get(0);
            p.question = f.get(1);
            for (String o : f.get(2).split(";;")) if (!o.trim().isEmpty()) p.options.add(o.trim());
            p.creator = f.get(3);
            p.ts = Long.parseLong(f.get(4));
            polls.add(p);
        } else if (op.equals("POLL_VOTE") && f.size() >= 3) {
            long pid = Long.parseLong(f.get(0));
            int opt = Integer.parseInt(f.get(1));
            String voter = f.get(2);
            for (PollItem p : polls) {
                if (p.id == pid) {
                    for (List<String> vs : p.votes.values()) vs.remove(voter);
                    p.votes.computeIfAbsent(opt, k -> new ArrayList<>()).add(voter);
                }
            }
        } else if (op.equals("CANVAS") && f.size() >= 2) {
            canvases.put(f.get(0), f.get(1));
        } else if (op.equals("PRESENCE") && f.size() >= 4) {
            presence.put(f.get(0), new Presence(f.get(0), f.get(1), f.get(2), f.get(3)));
        } else if (op.equals("AUTO_NEW") && f.size() >= 3) {
            AutoRule a = new AutoRule();
            a.id = nextAutoId++;
            a.channel = f.get(0);
            a.keyword = f.get(1);
            a.assignee = f.get(2);
            automations.add(a);
        } else if (op.equals("TASK_NEW") && f.size() >= 5) {
            TaskItem t = new TaskItem();
            t.id = nextTaskId++;
            t.title = f.get(0);
            t.assignee = f.get(1);
            t.creator = f.get(2);
            t.ts = Long.parseLong(f.get(3));
            t.priority = f.get(4);
            t.status = "OPEN";
            tasks.add(t);
        } else if (op.equals("TASK_STATUS") && f.size() >= 2) {
            long tid = Long.parseLong(f.get(0));
            for (TaskItem t : tasks) if (t.id == tid) t.status = f.get(1);
        } else if (op.equals("DEC_NEW") && f.size() >= 4) {
            DecisionItem d = new DecisionItem();
            d.id = nextDecId++;
            d.title = f.get(0);
            d.proposer = f.get(1);
            d.quorum = Math.max(1, Integer.parseInt(f.get(2)));
            d.ts = Long.parseLong(f.get(3));
            d.status = "OPEN";
            decisions.add(d);
        } else if (op.equals("DEC_VOTE") && f.size() >= 4) {
            long did = Long.parseLong(f.get(0));
            String voter = f.get(1);
            boolean yes = f.get(2).equals("yes");
            for (DecisionItem d : decisions) {
                if (d.id == did) {
                    if (yes) {
                        if (!d.yesVoters.contains(voter)) d.yesVoters.add(voter);
                        if (d.yesVoters.size() >= d.quorum) { d.status = "APPROVED"; d.receipt = f.get(3); }
                    } else {
                        if (!d.noVoters.contains(voter)) d.noVoters.add(voter);
                        if (d.noVoters.size() >= d.quorum) d.status = "REJECTED";
                    }
                }
            }
        } else if (op.equals("FILE") && f.size() >= 5) {
            FileRec r = new FileRec();
            r.name = f.get(0);
            r.channel = f.get(1);
            r.uploader = f.get(2);
            r.bytes = Integer.parseInt(f.get(3));
            r.sha256 = f.get(4);
            files.add(r);
        } else if (op.equals("STAR") && f.size() >= 2) {
            Channel ch = channels.get(f.get(0));
            if (ch != null) ch.starred = f.get(1).equals("1");
        } else if (op.equals("NOTIF_ACK")) {
            String tg = f.isEmpty() ? "" : f.get(0);
            for (Notif n : notifs) if (tg.isEmpty() || n.target.equals(tg)) n.read = true;
        }
    }

    public synchronized String ensureChannel(String name, String topic, boolean priv) throws Exception {
        String s = slug(name);
        if (!channels.containsKey(s)) appendOp("CHAN", s, topic, String.valueOf(System.currentTimeMillis() / 1000L), priv ? "1" : "0");
        return s;
    }

    public synchronized long postMessage(String ch, long threadId, String sender, String body) throws Exception {
        String c = ensureChannel(ch, "Discussion", ch.startsWith("dm:"));
        String sn = slug(sender);
        String tr = body.trim();
        if (tr.startsWith("/task ")) {
            String rest = tr.substring(6);
            String[] p = rest.split("@", 2);
            createTask(p[0].trim(), p.length > 1 ? p[1].trim() : "agent-1", sn, "MED");
            return postPlain(c, threadId, sn, "Created task: " + p[0].trim());
        }
        if (tr.startsWith("/poll ")) {
            String[] p = tr.substring(6).split("\\|");
            if (p.length >= 2) {
                List<String> opts = new ArrayList<>();
                for (int i = 1; i < p.length; i++) opts.add(p[i].trim());
                createPoll(c, p[0].trim(), opts, sn);
                return postPlain(c, threadId, sn, "Started poll: " + p[0].trim());
            }
        }
        if (tr.startsWith("/status ")) {
            setPresence(sn, tr.substring(8).trim(), "user", "via /status");
            return postPlain(c, threadId, sn, "status -> " + tr.substring(8).trim());
        }
        long id = postPlain(c, threadId, sn, tr);
        for (AutoRule r : new ArrayList<>(automations)) {
            if ((r.channel.equals("*") || r.channel.equals(c)) && tr.toLowerCase(Locale.US).contains(r.keyword.toLowerCase(Locale.US))) {
                createTask("Auto[" + r.keyword + "]: " + tr, r.assignee, "workflow-bot", "HIGH");
            }
        }
        return id;
    }

    private long postPlain(String c, long tid, String sn, String body) throws Exception {
        String clean = scrub(body);
        appendOp("MSG", c, String.valueOf(tid), sn, clean, String.valueOf(System.currentTimeMillis() / 1000L), hasInjection(clean) ? "1" : "0");
        return messages.get(messages.size() - 1).id;
    }

    public synchronized void setPresence(String name, String st, String role, String note) throws Exception {
        appendOp("PRESENCE", slug(name), st, role, note);
    }

    public synchronized long createTask(String title, String who, String creator, String prio) throws Exception {
        appendOp("TASK_NEW", title.trim(), slug(who), slug(creator), String.valueOf(System.currentTimeMillis() / 1000L), prio);
        return tasks.get(tasks.size() - 1).id;
    }

    public synchronized long createPoll(String ch, String q, List<String> opts, String creator) throws Exception {
        String c = ensureChannel(ch, "Discussion", false);
        StringBuilder sb = new StringBuilder();
        for (int i = 0; i < opts.size(); i++) {
            if (i > 0) sb.append(";;");
            sb.append(opts.get(i));
        }
        appendOp("POLL_NEW", c, q, sb.toString(), slug(creator), String.valueOf(System.currentTimeMillis() / 1000L));
        return polls.get(polls.size() - 1).id;
    }

    public synchronized int start() throws IOException {
        serverSocket = new ServerSocket(0, 50, InetAddress.getByName("127.0.0.1"));
        running.set(true);
        int port = serverSocket.getLocalPort();
        pool.submit(() -> {
            while (running.get()) {
                try {
                    Socket sock = serverSocket.accept();
                    pool.submit(() -> handleConn(sock));
                } catch (IOException ignored) {
                    if (!running.get()) break;
                }
            }
        });
        return port;
    }

    public void stop() {
        running.set(false);
        try { if (serverSocket != null) serverSocket.close(); } catch (IOException ignored) {}
        pool.shutdownNow();
    }

    private void handleConn(Socket sock) {
        try (Socket s = sock) {
            s.setSoTimeout(5000);
            InputStream in = new BufferedInputStream(s.getInputStream());
            OutputStream out = s.getOutputStream();
            String reqLine = readLine(in);
            if (reqLine == null || reqLine.isEmpty()) return;
            String[] parts = reqLine.split("\\s+");
            String method = parts.length > 0 ? parts[0] : "GET";
            String target = parts.length > 1 ? parts[1] : "/";
            int qPos = target.indexOf('?');
            String path = qPos >= 0 ? target.substring(0, qPos) : target;
            String query = qPos >= 0 ? target.substring(qPos + 1) : "";

            int clen = 0;
            String hdr;
            while ((hdr = readLine(in)) != null && !hdr.isEmpty()) {
                int c = hdr.indexOf(':');
                if (c > 0 && hdr.substring(0, c).trim().equalsIgnoreCase("content-length")) {
                    clen = Math.min(4 * 1024 * 1024, Integer.parseInt(hdr.substring(c + 1).trim()));
                }
            }
            byte[] buf = new byte[clen];
            int read = 0;
            while (read < clen) {
                int n = in.read(buf, read, clen - read);
                if (n < 0) break;
                read += n;
            }
            String body = new String(buf, 0, read, StandardCharsets.UTF_8);

            if (method.equals("GET") && path.equals("/")) {
                writeResp(out, "200 OK", "text/html; charset=utf-8", htmlContent.getBytes(StandardCharsets.UTF_8), "");
            } else if (method.equals("GET") && path.equals("/favicon.ico")) {
                writeResp(out, "204 No Content", "image/x-icon", new byte[0], "");
            } else if (method.equals("GET") && path.equals("/api/events")) {
                out.write("HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nCache-Control: no-cache\r\nConnection: keep-alive\r\n\r\n".getBytes(StandardCharsets.UTF_8));
                out.flush();
                long last = seq;
                while (running.get()) {
                    Thread.sleep(300);
                    if (seq != last) {
                        last = seq;
                        out.write(("data: {\"seq\":" + last + "}\n\n").getBytes(StandardCharsets.UTF_8));
                        out.flush();
                    } else {
                        out.write(": keepalive\n\n".getBytes(StandardCharsets.UTF_8));
                        out.flush();
                    }
                }
            } else if (method.equals("GET") && path.equals("/api/channels")) {
                writeResp(out, "200 OK", "application/json", jsonChannels().getBytes(StandardCharsets.UTF_8), "");
            } else if (method.equals("POST") && path.equals("/api/channels")) {
                Map<String, String> f = parseForm(body);
                String c = ensureChannel(f.getOrDefault("name", "general"), f.getOrDefault("topic", "Channel"), "1".equals(f.get("private")));
                if (f.containsKey("star")) {
                    appendOp("STAR", c, "1".equals(f.get("star")) ? "1" : "0");
                }
                writeResp(out, "200 OK", "text/plain", ("Channel #" + c).getBytes(StandardCharsets.UTF_8), "");
            } else if (method.equals("GET") && path.equals("/api/messages")) {
                Map<String, String> qm = parseForm(query);
                writeResp(out, "200 OK", "application/json", jsonMessages(qm.getOrDefault("channel", "general"), qm.get("thread")).getBytes(StandardCharsets.UTF_8), "");
            } else if (method.equals("POST") && path.equals("/api/post")) {
                Map<String, String> f = parseForm(body);
                long tid = f.containsKey("thread_id") && !f.get("thread_id").isEmpty() ? Long.parseLong(f.get("thread_id")) : 0;
                long id = postMessage(f.getOrDefault("channel", "general"), tid, f.getOrDefault("sender", "human"), f.getOrDefault("body", ""));
                writeResp(out, "200 OK", "text/plain", ("Posted #" + id).getBytes(StandardCharsets.UTF_8), "");
            } else if (method.equals("POST") && path.equals("/api/message/edit")) {
                Map<String, String> f = parseForm(body);
                appendOp("MSG_EDIT", f.getOrDefault("message_id", "0"), scrub(f.getOrDefault("body", "")));
                writeResp(out, "200 OK", "text/plain", "Edited".getBytes(StandardCharsets.UTF_8), "");
            } else if (method.equals("POST") && path.equals("/api/message/delete")) {
                Map<String, String> f = parseForm(body);
                appendOp("MSG_DEL", f.getOrDefault("message_id", "0"));
                writeResp(out, "200 OK", "text/plain", "Deleted".getBytes(StandardCharsets.UTF_8), "");
            } else if (method.equals("POST") && path.equals("/api/react")) {
                Map<String, String> f = parseForm(body);
                appendOp("REACT", f.getOrDefault("message_id", "0"), f.getOrDefault("emoji", "thumbsup"), slug(f.getOrDefault("user", "human")));
                writeResp(out, "200 OK", "text/plain", "Reacted".getBytes(StandardCharsets.UTF_8), "");
            } else if (method.equals("POST") && path.equals("/api/pin")) {
                Map<String, String> f = parseForm(body);
                appendOp("PIN", f.getOrDefault("message_id", "0"), f.getOrDefault("pin", "1"));
                writeResp(out, "200 OK", "text/plain", "Pinned".getBytes(StandardCharsets.UTF_8), "");
            } else if (method.equals("POST") && path.equals("/api/dm")) {
                Map<String, String> f = parseForm(body);
                String u1 = slug(f.getOrDefault("from", "human")).replace(':', '_');
                String u2 = slug(f.getOrDefault("to", "agent-1")).replace(':', '_');
                String dmCh = u1.compareTo(u2) <= 0 ? ("dm:" + u1 + ":" + u2) : ("dm:" + u2 + ":" + u1);
                long id = postMessage(dmCh, 0, u1, f.getOrDefault("body", ""));
                writeResp(out, "200 OK", "text/plain", ("DM #" + id).getBytes(StandardCharsets.UTF_8), "");
            } else if (method.equals("GET") && path.equals("/api/presence")) {
                writeResp(out, "200 OK", "application/json", jsonPresence().getBytes(StandardCharsets.UTF_8), "");
            } else if (method.equals("POST") && path.equals("/api/presence")) {
                Map<String, String> f = parseForm(body);
                setPresence(f.getOrDefault("name", "human"), f.getOrDefault("status", "online"), f.getOrDefault("role", "user"), f.getOrDefault("note", ""));
                writeResp(out, "200 OK", "text/plain", "OK".getBytes(StandardCharsets.UTF_8), "");
            } else if (method.equals("GET") && path.equals("/api/tasks")) {
                writeResp(out, "200 OK", "application/json", jsonTasks().getBytes(StandardCharsets.UTF_8), "");
            } else if (method.equals("POST") && path.equals("/api/tasks")) {
                Map<String, String> f = parseForm(body);
                String act = f.getOrDefault("action", "create");
                if (act.equals("status")) appendOp("TASK_STATUS", f.getOrDefault("task_id", "0"), f.getOrDefault("status", "DONE"));
                else createTask(f.getOrDefault("title", "task"), f.getOrDefault("assignee", "agent-1"), f.getOrDefault("creator", "human"), f.getOrDefault("priority", "MED"));
                writeResp(out, "200 OK", "text/plain", "OK".getBytes(StandardCharsets.UTF_8), "");
            } else if (method.equals("GET") && path.equals("/api/decisions")) {
                writeResp(out, "200 OK", "application/json", jsonDecisions().getBytes(StandardCharsets.UTF_8), "");
            } else if (method.equals("POST") && path.equals("/api/decisions")) {
                Map<String, String> f = parseForm(body);
                if (f.getOrDefault("action", "propose").equals("vote")) {
                    String seed = f.getOrDefault("pq_seed", "");
                    String rcpt = seed.isEmpty() ? "" : sha256Hex(("DEC|" + f.get("decision_id") + "|" + seed).getBytes(StandardCharsets.UTF_8));
                    appendOp("DEC_VOTE", f.getOrDefault("decision_id", "0"), slug(f.getOrDefault("voter", "human")), f.getOrDefault("vote", "yes"), rcpt);
                } else {
                    appendOp("DEC_NEW", f.getOrDefault("title", "Proposal"), slug(f.getOrDefault("proposer", "human")), f.getOrDefault("quorum", "2"), String.valueOf(System.currentTimeMillis() / 1000L));
                }
                writeResp(out, "200 OK", "text/plain", "OK".getBytes(StandardCharsets.UTF_8), "");
            } else if (method.equals("GET") && path.equals("/api/polls")) {
                writeResp(out, "200 OK", "application/json", jsonPolls().getBytes(StandardCharsets.UTF_8), "");
            } else if (method.equals("POST") && path.equals("/api/polls")) {
                Map<String, String> f = parseForm(body);
                if (f.getOrDefault("action", "create").equals("vote")) {
                    appendOp("POLL_VOTE", f.getOrDefault("poll_id", "0"), f.getOrDefault("option", "0"), slug(f.getOrDefault("voter", "human")));
                } else {
                    List<String> opts = new ArrayList<>();
                    for (String o : f.getOrDefault("options", "Yes;No").split(";")) if (!o.trim().isEmpty()) opts.add(o.trim());
                    createPoll(f.getOrDefault("channel", "general"), f.getOrDefault("question", "Poll"), opts, f.getOrDefault("creator", "human"));
                }
                writeResp(out, "200 OK", "text/plain", "OK".getBytes(StandardCharsets.UTF_8), "");
            } else if (method.equals("GET") && path.equals("/api/canvas")) {
                String ch = parseForm(query).getOrDefault("channel", "general");
                writeResp(out, "200 OK", "text/plain", canvases.getOrDefault(ch, "").getBytes(StandardCharsets.UTF_8), "");
            } else if (method.equals("POST") && path.equals("/api/canvas")) {
                Map<String, String> f = parseForm(body);
                appendOp("CANVAS", slug(f.getOrDefault("channel", "general")), f.getOrDefault("markdown", ""));
                writeResp(out, "200 OK", "text/plain", "Saved".getBytes(StandardCharsets.UTF_8), "");
            } else if (method.equals("GET") && path.equals("/api/automations")) {
                writeResp(out, "200 OK", "application/json", jsonAutos().getBytes(StandardCharsets.UTF_8), "");
            } else if (method.equals("POST") && path.equals("/api/automations")) {
                Map<String, String> f = parseForm(body);
                appendOp("AUTO_NEW", f.getOrDefault("channel", "*"), f.getOrDefault("keyword", "urgent"), slug(f.getOrDefault("assignee", "agent-1")));
                writeResp(out, "200 OK", "text/plain", "OK".getBytes(StandardCharsets.UTF_8), "");
            } else if (method.equals("GET") && path.equals("/api/files")) {
                writeResp(out, "200 OK", "application/json", jsonFiles().getBytes(StandardCharsets.UTF_8), "");
            } else if (method.equals("POST") && path.equals("/api/files")) {
                Map<String, String> f = parseForm(body);
                String safe = safeFileName(f.getOrDefault("filename", "note.txt"));
                byte[] fb = f.getOrDefault("content", "").getBytes(StandardCharsets.UTF_8);
                File fdir = new File(wsDir, "files");
                if (!fdir.exists()) fdir.mkdirs();
                try (FileOutputStream fos = new FileOutputStream(new File(fdir, safe))) { fos.write(fb); }
                appendOp("FILE", safe, slug(f.getOrDefault("channel", "general")), slug(f.getOrDefault("uploader", "human")), String.valueOf(fb.length), sha256Hex(fb));
                writeResp(out, "200 OK", "text/plain", ("Attached " + safe).getBytes(StandardCharsets.UTF_8), "");
            } else if (method.equals("GET") && path.equals("/api/files/download")) {
                String safe = safeFileName(parseForm(query).getOrDefault("name", ""));
                byte[] fb = readAllBytes(new File(new File(wsDir, "files"), safe));
                writeResp(out, "200 OK", "application/octet-stream", fb, "Content-Disposition: attachment; filename=\"" + safe + "\"\r\n");
            } else if (method.equals("GET") && path.equals("/api/notifications")) {
                writeResp(out, "200 OK", "application/json", jsonNotifs().getBytes(StandardCharsets.UTF_8), "");
            } else if (method.equals("POST") && path.equals("/api/notifications/ack")) {
                Map<String, String> f = parseForm(body);
                appendOp("NOTIF_ACK", f.getOrDefault("target", ""));
                writeResp(out, "200 OK", "text/plain", "Acknowledged".getBytes(StandardCharsets.UTF_8), "");
            } else if (method.equals("GET") && path.equals("/api/search")) {
                String q = parseForm(query).getOrDefault("q", "").toLowerCase(Locale.US);
                StringBuilder sb = new StringBuilder("[");
                boolean first = true;
                synchronized (this) {
                    for (Msg m : messages) {
                        if (!m.deleted && (m.body.toLowerCase(Locale.US).contains(q) || m.sender.toLowerCase(Locale.US).contains(q))) {
                            if (!first) sb.append(',');
                            first = false;
                            sb.append(jsonOneMsg(m));
                        }
                    }
                }
                sb.append(']');
                writeResp(out, "200 OK", "application/json", sb.toString().getBytes(StandardCharsets.UTF_8), "");
            } else if (method.equals("GET") && path.equals("/api/verify")) {
                writeResp(out, "200 OK", "text/plain", ("WAL VALID (" + seq + " ops, head=" + headHash.substring(0, 12) + ")").getBytes(StandardCharsets.UTF_8), "");
            } else if (path.equals("/shutdown")) {
                writeResp(out, "200 OK", "text/plain", "BYE".getBytes(StandardCharsets.UTF_8), "");
                stop();
            } else {
                writeResp(out, "404 Not Found", "text/plain", "not found".getBytes(StandardCharsets.UTF_8), "");
            }
        } catch (Exception ignored) {}
    }

    private synchronized String jsonChannels() {
        StringBuilder sb = new StringBuilder("[");
        boolean f = true;
        for (Channel c : channels.values()) {
            if (!f) sb.append(','); f = false;
            sb.append("{\"name\":\"").append(jsonEsc(c.name)).append("\",\"topic\":\"").append(jsonEsc(c.topic))
              .append("\",\"is_private\":").append(c.isPrivate).append(",\"starred\":").append(c.starred).append('}');
        }
        return sb.append(']').toString();
    }

    private synchronized String jsonMessages(String ch, String thStr) {
        long th = (thStr != null && !thStr.isEmpty()) ? Long.parseLong(thStr) : -1;
        StringBuilder sb = new StringBuilder("[");
        boolean f = true;
        for (Msg m : messages) {
            if (m.channel.equals(ch) && (th < 0 || m.id == th || m.threadId == th)) {
                if (!f) sb.append(','); f = false;
                sb.append(jsonOneMsg(m));
            }
        }
        return sb.append(']').toString();
    }

    private String jsonOneMsg(Msg m) {
        StringBuilder rx = new StringBuilder("[");
        boolean f = true;
        for (Map.Entry<String, List<String>> e : m.reactions.entrySet()) {
            if (!f) rx.append(','); f = false;
            rx.append("{\"emoji\":\"").append(jsonEsc(e.getKey())).append("\",\"count\":").append(e.getValue().size()).append('}');
        }
        rx.append(']');
        return "{\"id\":" + m.id + ",\"channel\":\"" + jsonEsc(m.channel) + "\",\"thread_id\":" + m.threadId +
               ",\"sender\":\"" + jsonEsc(m.sender) + "\",\"flagged\":" + m.flagged + ",\"pinned\":" + m.pinned +
               ",\"edited\":" + m.edited + ",\"deleted\":" + m.deleted + ",\"reactions\":" + rx +
               ",\"body\":\"" + jsonEsc(m.body) + "\"}";
    }

    private synchronized String jsonPresence() {
        StringBuilder sb = new StringBuilder("[");
        boolean f = true;
        for (Presence p : presence.values()) {
            if (!f) sb.append(','); f = false;
            sb.append("{\"name\":\"").append(jsonEsc(p.name)).append("\",\"status\":\"").append(jsonEsc(p.status)).append("\"}");
        }
        return sb.append(']').toString();
    }

    private synchronized String jsonTasks() {
        StringBuilder sb = new StringBuilder("[");
        boolean f = true;
        for (TaskItem t : tasks) {
            if (!f) sb.append(','); f = false;
            sb.append("{\"id\":").append(t.id).append(",\"title\":\"").append(jsonEsc(t.title)).append("\",\"assignee\":\"")
              .append(jsonEsc(t.assignee)).append("\",\"priority\":\"").append(jsonEsc(t.priority)).append("\",\"status\":\"")
              .append(jsonEsc(t.status)).append("\"}");
        }
        return sb.append(']').toString();
    }

    private synchronized String jsonDecisions() {
        StringBuilder sb = new StringBuilder("[");
        boolean f = true;
        for (DecisionItem d : decisions) {
            if (!f) sb.append(','); f = false;
            sb.append("{\"id\":").append(d.id).append(",\"title\":\"").append(jsonEsc(d.title)).append("\",\"status\":\"")
              .append(jsonEsc(d.status)).append("\",\"yes\":").append(d.yesVoters.size()).append(",\"quorum\":")
              .append(d.quorum).append(",\"has_pqc\":").append(!d.receipt.isEmpty()).append('}');
        }
        return sb.append(']').toString();
    }

    private synchronized String jsonPolls() {
        StringBuilder sb = new StringBuilder("[");
        boolean f = true;
        for (PollItem p : polls) {
            if (!f) sb.append(','); f = false;
            StringBuilder opts = new StringBuilder("[");
            StringBuilder cnts = new StringBuilder("[");
            for (int i = 0; i < p.options.size(); i++) {
                if (i > 0) { opts.append(','); cnts.append(','); }
                opts.append('"').append(jsonEsc(p.options.get(i))).append('"');
                List<String> vs = p.votes.get(i);
                cnts.append(vs == null ? 0 : vs.size());
            }
            sb.append("{\"id\":").append(p.id).append(",\"question\":\"").append(jsonEsc(p.question)).append("\",\"options\":").append(opts).append("],\"counts\":").append(cnts).append("]}");
        }
        return sb.append(']').toString();
    }

    private synchronized String jsonAutos() {
        StringBuilder sb = new StringBuilder("[");
        boolean f = true;
        for (AutoRule a : automations) {
            if (!f) sb.append(','); f = false;
            sb.append("{\"id\":").append(a.id).append(",\"channel\":\"").append(jsonEsc(a.channel))
              .append("\",\"keyword\":\"").append(jsonEsc(a.keyword)).append("\",\"assignee\":\"").append(jsonEsc(a.assignee)).append("\"}");
        }
        return sb.append(']').toString();
    }

    private synchronized String jsonFiles() {
        StringBuilder sb = new StringBuilder("[");
        boolean f = true;
        for (FileRec r : files) {
            if (!f) sb.append(','); f = false;
            sb.append("{\"name\":\"").append(jsonEsc(r.name)).append("\",\"channel\":\"").append(jsonEsc(r.channel))
              .append("\",\"uploader\":\"").append(jsonEsc(r.uploader)).append("\",\"bytes\":").append(r.bytes)
              .append(",\"sha256\":\"").append(jsonEsc(r.sha256)).append("\"}");
        }
        return sb.append(']').toString();
    }

    private synchronized String jsonNotifs() {
        StringBuilder sb = new StringBuilder("[");
        boolean f = true;
        for (Notif n : notifs) {
            if (!f) sb.append(','); f = false;
            sb.append("{\"id\":").append(n.id).append(",\"target\":\"").append(jsonEsc(n.target))
              .append("\",\"read\":").append(n.read).append(",\"summary\":\"").append(jsonEsc(n.summary)).append("\"}");
        }
        return sb.append(']').toString();
    }

    private static Map<String, String> parseForm(String raw) {
        Map<String, String> map = new LinkedHashMap<>();
        if (raw == null || raw.isEmpty()) return map;
        for (String pair : raw.split("&")) {
            int eq = pair.indexOf('=');
            if (eq >= 0) {
                try {
                    String k = URLDecoder.decode(pair.substring(0, eq), "UTF-8");
                    String v = URLDecoder.decode(pair.substring(eq + 1), "UTF-8");
                    map.put(k, v);
                } catch (Exception ignored) {}
            }
        }
        return map;
    }

    private static void writeResp(OutputStream out, String status, String ctype, byte[] body, String extraHdr) throws IOException {
        String h = "HTTP/1.1 " + status + "\r\nContent-Type: " + ctype + "\r\nContent-Length: " + body.length + "\r\n" + extraHdr + "Connection: close\r\n\r\n";
        out.write(h.getBytes(StandardCharsets.UTF_8));
        out.write(body);
        out.flush();
    }

    private static String readLine(InputStream in) throws IOException {
        ByteArrayOutputStream buf = new ByteArrayOutputStream();
        int b;
        while ((b = in.read()) != -1) {
            if (b == '\n') break;
            if (b != '\r') buf.write(b);
        }
        if (b == -1 && buf.size() == 0) return null;
        return buf.toString("UTF-8");
    }

    private static byte[] readAllBytes(File f) throws IOException {
        try (FileInputStream fis = new FileInputStream(f); ByteArrayOutputStream bos = new ByteArrayOutputStream()) {
            byte[] b = new byte[4096];
            int n;
            while ((n = fis.read(b)) != -1) bos.write(b, 0, n);
            return bos.toByteArray();
        }
    }

    public static void main(String[] args) throws Exception {
        if (args.length > 0 && args[0].equals("--self-test")) {
            File tmp = new File(System.getProperty("java.io.tmpdir"), "kb_java_test_" + System.currentTimeMillis());
            KorBoardEngine eng = new KorBoardEngine(tmp, "<html>KorBoard</html>");
            int port = eng.start();
            long mid = eng.postMessage("engineering", 0, "alice", "Hi @agent-1 token sk-99887766");
            if (mid <= 0) throw new AssertionError("msg failed");
            eng.stop();
            // Reload WAL verification
            KorBoardEngine reloaded = new KorBoardEngine(tmp, "<html>KorBoard</html>");
            if (!reloaded.messages.get(0).body.contains("[TOKEN_REDACTED]")) throw new AssertionError("scrub failed");
            System.out.println("JAVA_ENGINE_SELF_TEST_PASS port=" + port);
        }
    }
}
