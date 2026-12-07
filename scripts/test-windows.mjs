// Starts the built Ryoku on Windows, uses it as a person would, and closes it.
// node scripts/test-windows.mjs <Ryoku folder> <folder for screenshots>
import { spawn, execFileSync } from "node:child_process";
import { mkdirSync } from "node:fs";
import path from "node:path";

const [dir, shots] = process.argv.slice(2).map((p) => path.resolve(p));
mkdirSync(shots, { recursive: true });
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const ps = (script) => execFileSync("powershell", ["-NoProfile", "-Command", script], { encoding: "utf8" }).trim();
const failures = [];
function check(name, ok, detail = "") {
  console.log(`${ok ? "ok  " : "FAIL"} ${name} ${detail}`);
  if (!ok) failures.push(name);
}
const processes = () => JSON.parse(ps(`ConvertTo-Json @(Get-Process | Where-Object { $_.Path -like '${dir}\\*' } | ForEach-Object { @{ name = $_.Name; what = $_.Description; mb = [int]($_.PrivateMemorySize64 / 1MB); title = $_.MainWindowTitle } })`) || "[]");
function shot(name) {
  const file = path.join(shots, `${name}.png`);
  return ps(`Add-Type -AssemblyName System.Windows.Forms, System.Drawing; $b = [Windows.Forms.Screen]::PrimaryScreen.Bounds; $i = New-Object Drawing.Bitmap $b.Width, $b.Height; [Drawing.Graphics]::FromImage($i).CopyFromScreen(0, 0, 0, 0, $b.Size); $i.Save('${file}')`);
}
const targets = async () => (await fetch("http://127.0.0.1:9333/json")).json();
async function evaluate(match, expression) {
  const page = (await targets()).find((t) => t.type === "page" && t.url.includes(match));
  if (!page) throw new Error(`No page at ${match}`);
  const ws = new WebSocket(page.webSocketDebuggerUrl);
  await new Promise((r, j) => ((ws.onopen = r), (ws.onerror = j)));
  const reply = new Promise((r) => (ws.onmessage = (m) => r(JSON.parse(m.data))));
  ws.send(JSON.stringify({ id: 1, method: "Runtime.evaluate", params: { expression, awaitPromise: true, returnByValue: true } }));
  const out = await reply;
  ws.close();
  return out.result?.result?.value;
}

const exe = path.join(dir, "Ryoku.exe");
const start = (...args) => spawn(exe, args, { env: { ...process.env, RYOKU_ENGINE_ARGS: "--remote-debugging-port=9333" }, detached: true, stdio: "ignore" }).unref();

start();
let pages = [];
for (let i = 0; i < 40 && !pages.some((p) => p.url.includes("/welcome")); i++) {
  await sleep(1500);
  pages = await targets().catch(() => []);
}
await sleep(4000);
shot("1-welcome");
const welcome = pages.find((p) => p.url.includes("/welcome"));
check("opens on the welcome page", welcome, pages.map((p) => p.url).join(" "));
const base = new URL(welcome?.url || "http://ryoku.localhost").origin;
console.log("     address", base);
const list = processes();
console.log("    ", JSON.stringify(list));
check("shows as Ryoku in Task Manager", list.length > 3 && list.every((p) => p.what === "Ryoku"), [...new Set(list.map((p) => p.what))].join());
console.log("     memory", list.reduce((n, p) => n + p.mb, 0), "MB");

start(`${base}/settings#appearance`);
await sleep(6000);
check("a second start opens in the same window", (await targets()).some((t) => t.url.includes("/settings")));
check("extension loaded", (await targets()).some((t) => t.url.startsWith("chrome-extension://nedoodhdfklakjaoeiokampkhfccmnpi")) || (await evaluate("/settings", "NR.extension({}).then(r => r !== null)")));
shot("2-settings");
for (const [i, name] of [[3, "forest"], [4, "ocean"], [5, "sunset"]]) {
  await evaluate("/settings", `document.querySelectorAll(".theme-card")[${i}].click()`);
  await sleep(4500);
  shot(`3-${name}`);
  const asks = await evaluate("/settings", `!document.getElementById("restart-bar").hidden`);
  check(`theme ${name} without a restart`, asks === false);
}
await evaluate("/settings", `NR.api("/api/shell/command", "POST", { action: "restart" }).catch(() => {})`);
await sleep(15000);
check("comes back after a restart", (await targets().catch(() => [])).some((t) => t.url.includes("/settings")));
shot("4-restarted");

ps(`Get-Process | Where-Object { $_.Path -like '${dir}\\engine\\*' -and $_.MainWindowHandle -ne 0 } | ForEach-Object { $_.CloseMainWindow() }`);
await sleep(18000);
check("leaves nothing running", processes().length === 0, JSON.stringify(processes()));
shot("5-closed");
if (failures.length) {
  console.log("FAILED:", failures.join("; "));
  process.exit(1);
}
