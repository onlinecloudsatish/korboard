// KorBoard Zero-Dependency JavaScript / Node 22+ ESM SDK
export class KorBoardClient {
  constructor(baseUrl = "http://127.0.0.1:7879") {
    const clean = String(baseUrl).trim().replace(/\/+$/, "");
    if (!clean.startsWith("http://") && !clean.startsWith("https://")) {
      throw new Error("baseUrl must start with http:// or https://");
    }
    this.baseUrl = clean;
  }

  async _post(path, obj) {
    const body = new URLSearchParams(obj).toString();
    const res = await fetch(`${this.baseUrl}${path}`, {
      method: "POST",
      headers: { "Content-Type": "application/x-www-form-urlencoded" },
      body,
    });
    return res.text();
  }

  async channels() {
    return (await fetch(`${this.baseUrl}/api/channels`)).json();
  }
  async post(channel, sender, body, threadId = 0) {
    return this._post("/api/post", { channel, sender, body, thread_id: String(threadId) });
  }
  async dm(from, to, body) {
    return this._post("/api/dm", { from, to, body });
  }
  async react(messageId, emoji, user) {
    return this._post("/api/react", { message_id: String(messageId), emoji, user });
  }
  async createTask(title, assignee = "agent-1", priority = "MED", creator = "js-sdk") {
    return this._post("/api/tasks", { action: "create", title, assignee, priority, creator });
  }
  async voteDecision(decisionId, voter, approve = true, pqSeed = "") {
    return this._post("/api/decisions", {
      action: "vote",
      decision_id: String(decisionId),
      voter,
      vote: approve ? "yes" : "no",
      pq_seed: pqSeed,
    });
  }
  async verifyWal() {
    return (await fetch(`${this.baseUrl}/api/verify`)).text();
  }
}
