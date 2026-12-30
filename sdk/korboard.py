"""KorBoard Python SDK (stdlib-only, zero external dependencies)."""
import http.client
import json
import urllib.parse


class KorBoardClient:
    def __init__(self, base_url: str = "http://127.0.0.1:7879"):
        clean = base_url.strip().rstrip("/")
        if not (clean.startswith("http://") or clean.startswith("https://")):
            raise ValueError("base_url must start with http:// or https://")
        self.base_url = clean
        parsed = urllib.parse.urlsplit(clean)
        self.scheme = parsed.scheme
        self.host = parsed.hostname or "127.0.0.1"
        self.port = parsed.port or (443 if self.scheme == "https" else 80)

    def _conn(self):
        if self.scheme == "https":
            return http.client.HTTPSConnection(self.host, self.port, timeout=10)
        return http.client.HTTPConnection(self.host, self.port, timeout=10)

    def _get(self, path: str):
        conn = self._conn()
        try:
            conn.request("GET", path)
            resp = conn.getresponse()
            raw = resp.read().decode("utf-8")
            ctype = resp.getheader("Content-Type", "")
            return json.loads(raw) if "json" in ctype else raw
        finally:
            conn.close()

    def _post(self, path: str, data: dict):
        encoded = urllib.parse.urlencode(data).encode("utf-8")
        conn = self._conn()
        try:
            conn.request("POST", path, body=encoded, headers={"Content-Type": "application/x-www-form-urlencoded"})
            resp = conn.getresponse()
            return resp.read().decode("utf-8")
        finally:
            conn.close()

    def channels(self):
        return self._get("/api/channels")

    def create_channel(self, name: str, topic: str = "Shared channel", private: bool = False):
        return self._post("/api/channels", {"name": name, "topic": topic, "private": "1" if private else "0"})

    def post(self, channel: str, sender: str, body: str, thread_id: int = 0):
        return self._post("/api/post", {"channel": channel, "thread_id": str(thread_id), "sender": sender, "body": body})

    def dm(self, sender: str, recipient: str, body: str):
        return self._post("/api/dm", {"from": sender, "to": recipient, "body": body})

    def messages(self, channel: str = "general"):
        return self._get(f"/api/messages?channel={urllib.parse.quote(channel)}")

    def react(self, message_id: int, emoji: str, user: str):
        return self._post("/api/react", {"message_id": str(message_id), "emoji": emoji, "user": user})

    def pin(self, message_id: int, pinned: bool = True):
        return self._post("/api/pin", {"message_id": str(message_id), "pin": "1" if pinned else "0"})

    def create_task(self, title: str, assignee: str = "agent-1", creator: str = "python-sdk", priority: str = "MED"):
        return self._post("/api/tasks", {"action": "create", "title": title, "assignee": assignee, "creator": creator, "priority": priority})

    def set_task_status(self, task_id: int, status: str):
        return self._post("/api/tasks", {"action": "status", "task_id": str(task_id), "status": status})

    def tasks(self):
        return self._get("/api/tasks")

    def propose_decision(self, title: str, proposer: str = "python-sdk", quorum: int = 2):
        return self._post("/api/decisions", {"action": "propose", "title": title, "proposer": proposer, "quorum": str(quorum)})

    def vote_decision(self, decision_id: int, voter: str, approve: bool = True, pq_seed: str = ""):
        return self._post("/api/decisions", {"action": "vote", "decision_id": str(decision_id), "voter": voter, "vote": "yes" if approve else "no", "pq_seed": pq_seed})

    def decisions(self):
        return self._get("/api/decisions")

    def create_poll(self, channel: str, question: str, options: list, creator: str = "python-sdk"):
        return self._post("/api/polls", {"action": "create", "channel": channel, "question": question, "options": ";".join(options), "creator": creator})

    def vote_poll(self, poll_id: int, option_idx: int, voter: str):
        return self._post("/api/polls", {"action": "vote", "poll_id": str(poll_id), "option": str(option_idx), "voter": voter})

    def update_canvas(self, channel: str, markdown: str):
        return self._post("/api/canvas", {"channel": channel, "markdown": markdown})

    def canvas(self, channel: str = "general"):
        return self._get(f"/api/canvas?channel={urllib.parse.quote(channel)}")

    def set_presence(self, name: str, status: str = "online", role: str = "agent", note: str = ""):
        return self._post("/api/presence", {"name": name, "status": status, "role": role, "note": note})

    def verify_wal(self):
        return self._get("/api/verify")
