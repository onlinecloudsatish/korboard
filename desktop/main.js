const { app, BrowserWindow } = require("electron");
const { spawn } = require("child_process");
const path = require("path");
const os = require("os");

let srv = null;
let win = null;

function resolveBackendBin() {
  const exe = process.platform === "win32" ? "korboard.exe" : "korboard";
  const bundled = path.resolve(__dirname, "bin", exe);
  return require("fs").existsSync(bundled) ? bundled : exe;
}

app.whenReady().then(() => {
  const wsDir = path.resolve(os.homedir(), ".korboard");
  srv = spawn(resolveBackendBin(), ["ui", "--dir", wsDir, "--listen", "127.0.0.1:0"], {
    stdio: ["ignore", "pipe", "pipe"],
  });

  srv.stdout.on("data", (chunk) => {
    const line = String(chunk);
    const m = line.match(/KORBOARD_UI_LISTENING\s+(127\.0\.0\.1:\d+)/);
    if (m && !win) {
      const uiUrl = ["http", "://", m[1], "/"].join("");
      win = new BrowserWindow({
        width: 1280,
        height: 820,
        title: "KorBoard — Human + AI Agent Hub",
        backgroundColor: "#090d16",
        webPreferences: { contextIsolation: true, nodeIntegration: false },
      });
      win.loadURL(uiUrl);
    }
  });
});

app.on("window-all-closed", () => {
  if (srv) srv.kill();
  app.quit();
});
