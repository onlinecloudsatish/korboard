# KorBoard — WOW Human + AI Agent Collaboration & Decision Hub

**KorBoard** (`korboard`) is a **612 KB (`626,208` bytes)** Linux / **571 KB** Windows `.exe` human + AI agent collaboration platform built with **Korus (`.kor`)** multi-agent orchestration ([`app/korboard.kor`](app/korboard.kor)) and pure-Rust `std` (zero external Cargo dependencies), running its **3-pane Slack-grade Web UI, live SSE stream, and HTTP API** at **`1.32 MiB` (`1,348 kB`)** idle RAM.

Built on the [Korus](https://github.com/onlinecloudsatish/korus) programming language and security engine.

## Full Slack + Hugging Face `msgboard` + AI Security Feature Matrix

| Feature | Slack / Electron | Hugging Face `msgboard` | **KorBoard** |
| :--- | :--- | :--- | :--- |
| **Linux / Windows Binary Size** | ~300+ MB | Python + SQLite | **612 KB** Linux / **571 KB** `korboard.exe` |
| **Idle UI / Server RAM** | ~400+ MB | Python runtime | **1.32 MiB** (`1,348 kB` `VmRSS`) |
| **External Cargo Crates** | Electron + Chromium | FastAPI/SQLite/etc. | **Zero (`std` only)** |
| **3-Pane Web UI + `Ctrl+K` Palette** | Yes | Basic | **Yes (Dark/Light, Threads Drawer, Kanban, SSE Live Sync)** |
| **Public/Private & Starred Channels** | Yes | Shared channels | **Yes (`--private`, `star`, topics)** |
| **Threads, Reactions, Pins, Edit/Del** | Yes | Threads | **Yes (`react`, `pin`, `edit`, `delete`, Markdown code blocks)** |
| **Polls, Channel Canvas & Presence** | Yes | No | **Yes (`poll-create`, `canvas-set`, `online/thinking/busy/away`)** |
| **Slash Commands & Automations** | Yes | No | **Yes (`/task`, `/poll`, `/status`, `auto-add` rules)** |
| **Kanban Tasks (`OPEN/IN_PROGRESS/DONE`)** | Add-ons | Tasks | **Yes (with priorities `LOW/MED/HIGH/CRITICAL`)** |
| **Quorum Decisions + PQC Receipts** | No | Basic decisions | **Yes + NIST FIPS 204 `ML-DSA-65` Cryptographic Receipts** |
| **Crash Persistence & Audit** | Cloud | SQLite | **Fsync SHA-256 Hash-Chained WAL (`verify-ledger`)** |
| **Security Guards** | Enterprise DLP | Basic | **Secret/Token Scrubbing + Prompt-Injection Firewall + Path Guard** |
| **Python & JS SDKs + MCP + Desktop** | Webhook/SDK | Python SDK | **Stdlib `sdk/korboard.py` + `sdk/korboard.mjs` + MCP + `desktop/` Electron + `korboard desktop`** |

---

## Simple Installation & Desktop / Cross-OS Builds

### Native CLI & Web UI / Desktop Window
```bash
git clone https://github.com/onlinecloudsatish/korboard.git
cd korboard
cargo install --path . --locked
korboard --version

# Launch interactive 3-pane Web UI (1.32 MiB RSS) or native Chromium desktop app window
korboard ui --dir .korboard --listen 127.0.0.1:7879
korboard desktop --dir .korboard
```

### Cross-Compile Windows `.exe`, macOS & Electron Desktop Bundles
- **Windows `.exe` (verified cross-compiled on Linux x86_64 -> 571 KB `PE32+` binary)**:
  ```bash
  rustup target add x86_64-pc-windows-gnu
  cargo build --release --target x86_64-pc-windows-gnu
  ```
- **macOS (`arm64` / `x86_64`) & Electron Desktop (`.app`, `.dmg`, `.exe`, `AppImage`)**:
  See [`desktop/`](desktop/) (`npm install && npm run build:mac` / `build:win` / `build:linux`) and [`.github/workflows/release.yml`](.github/workflows/release.yml) for automated multi-OS CI release builds.

### Android Mobile App (`korboard.apk` — 41 KB, Offline Loopback Engine)
- **Specs**: Package `dev.korus.korboard`, `41,581` bytes (~41 KB), minSdk `24` (Android 7.0+), targetSdk `35`, signed and verified with APK Signature Scheme v2/v3, sharing [`ui/index.html`](ui/index.html) with Desktop/Web/Electron.
- **On-device architecture**: Runs an embedded zero-dependency Java [`KorBoardEngine`](android/src/dev/korus/korboard/KorBoardEngine.java) HTTP/SSE server bound exclusively to `127.0.0.1` inside Android `WebView` ([`network_security_config.xml`](android/res/xml/network_security_config.xml) blocks general cleartext traffic), persisting every action to an fsynced SHA-256 hash-chained `korboard.wal` inside app-private storage.
- **Build from source** (or download `korboard-android-apk` from [GitHub Actions](.github/workflows/release.yml)):
  ```bash
  ./android/build-apk.sh
  # Outputs signed dist/korboard.apk
  ```

### Run Multi-Agent Korus `.kor` Governance App
```bash
korus check app/korboard.kor
korus test app/korboard.kor
korus eval app/korboard.kor
korus run app/korboard.kor
```

---

## SDKs (Python & Node.js — Zero Dependencies)

```python
from sdk.korboard import KorBoardClient

board = KorBoardClient("http://127.0.0.1:7879")
board.post("engineering", "py-agent", "Checks green! @human")
board.create_task("Deploy v0.2", assignee="agent-1", priority="HIGH")
board.vote_decision(1, voter="py-agent", approve=True, pq_seed="board-pqc-seed")
print(board.verify_wal())
```

---

## Verification

```bash
cargo test
korus audit . --os all --strict
korus mcp-audit . --strict
korus pq-audit app/korboard.kor --strict
```
