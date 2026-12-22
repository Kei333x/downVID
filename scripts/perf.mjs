// Performance measurements for downVID. Usage: node scripts/perf.mjs <startup|ram> [exe]
// Starts the release exe with temporary APPDATA/LOCALAPPDATA and drives it over CDP (WebView2).
import { execFileSync, spawn, spawnSync } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";

const mode = process.argv[2] ?? "startup";
const exe = process.argv[3] ?? path.resolve("src-tauri/target/release/downvid.exe");
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const spawned = [];
const UI_TIMEOUT_MS = 60000;

function launch(root) {
  const appdata = path.join(root, "appdata");
  const local = path.join(root, "local");
  fs.mkdirSync(appdata, { recursive: true });
  fs.mkdirSync(local, { recursive: true });
  {
    const stale = findProfilePort(path.join(root, "local"));
    if (stale) fs.rmSync(stale, { force: true });
  }
  const t0 = Date.now();
  const child = spawn(exe, [], {
    env: {
      ...process.env,
      APPDATA: appdata,
      LOCALAPPDATA: local,
      WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS: "--remote-debugging-port=0",
      WEBVIEW2_USER_DATA_FOLDER: path.join(root, "wv2"),
    },
    stdio: "ignore",
  });
  spawned.push(child.pid);
  return { child, t0, local, appdata };
}

async function waitPort(file, t0, timeout = 30000) {
  while (Date.now() - t0 < timeout) {
    if (fs.existsSync(file)) {
      const lines = fs.readFileSync(file, "utf8").split("\n");
      if (lines.length >= 2 && lines[1].trim()) return lines[0].trim();
    }
    await sleep(10);
  }
  throw new Error("timeout " + file);
}

function findProfilePort(local) {
  const stack = [path.join(path.dirname(local), "wv2")]; // local = <root>/local
  while (stack.length) {
    const d = stack.pop();
    let ents = [];
    try {
      ents = fs.readdirSync(d, { withFileTypes: true });
    } catch {
      continue;
    }
    for (const e of ents) {
      const p = path.join(d, e.name);
      if (e.isDirectory()) stack.push(p);
      else if (e.name === "DevToolsActivePort") return p;
    }
  }
  return null;
}

async function connect(local, t0) {
  let file = null;
  while (Date.now() - t0 < 30000) {
    file = findProfilePort(local);
    if (file) break;
    await sleep(10);
  }
  if (!file) throw new Error("DevToolsActivePort missing");
  const port = await waitPort(file, t0);
  let target;
  while (Date.now() - t0 < 30000) {
    try {
      const list = await (await fetch(`http://127.0.0.1:${port}/json`)).json();
      if (process.env.PERF_DEBUG) console.error(JSON.stringify(list.map((t) => [t.type, t.url])));
      target = list.find((t) => t.type === "page" && !t.url.startsWith("devtools"));
      if (target) break;
    } catch (e) {
      if (process.env.PERF_DEBUG) console.error("fetch", String(e));
      /* not ready yet */
    }
    await sleep(10);
  }
  const ws = new WebSocket(target.webSocketDebuggerUrl);
  await new Promise((r, j) => {
    ws.onopen = r;
    ws.onerror = j;
  });
  let id = 0;
  const pending = new Map();
  ws.onmessage = (m) => {
    const d = JSON.parse(m.data);
    if (d.id && pending.has(d.id)) {
      pending.get(d.id)(d);
      pending.delete(d.id);
    }
  };
  const evaluate = (expression) =>
    new Promise((res, rej) => {
      const i = ++id;
      pending.set(i, (d) =>
        d.result?.exceptionDetails
          ? rej(new Error(JSON.stringify(d.result.exceptionDetails)))
          : res(d.result?.result?.value),
      );
      ws.send(
        JSON.stringify({
          id: i,
          method: "Runtime.evaluate",
          params: { expression, awaitPromise: true, returnByValue: true },
        }),
      );
    });
  return { evaluate, ws };
}

const invoke = (cmd, args = {}) =>
  `window.__TAURI_INTERNALS__.invoke(${JSON.stringify(cmd)}, ${JSON.stringify(args)})`;

function killTree(pid) {
  spawnSync("taskkill", ["/PID", String(pid), "/T", "/F"], { stdio: "ignore" });
}

const median = (a) => {
  const s = [...a].sort((x, y) => x - y);
  return s[Math.floor(s.length / 2)];
};

async function startupRun(label, root) {
  const { child, t0, local } = launch(root);
  const { evaluate, ws } = await connect(local, t0);
  const tCdp = Date.now() - t0;
  let tUi;
  for (;;) {
    if (Date.now() - t0 > UI_TIMEOUT_MS) throw new Error("timeout: UI not mounted");
    try {
      const ok = await evaluate(
        `(async()=>{await ${invoke("ping")}; return document.getElementById('root')?.children.length>0})()`,
      );
      if (ok) {
        tUi = Date.now() - t0;
        break;
      }
    } catch {
      /* retry */
    }
    await sleep(10);
  }
  let tLog = null;
  const logDir = path.join(local, "downVID", "logs");
  for (let i = 0; i < 100 && tLog === null; i++) {
    try {
      for (const f of fs.readdirSync(logDir)) {
        const txt = fs.readFileSync(path.join(logDir, f), "utf8");
        if (txt.includes("started"))
          tLog = Math.round(fs.statSync(path.join(logDir, f)).birthtimeMs - t0);
      }
    } catch {
      /* nothing yet */
    }
    if (tLog === null) await sleep(20);
  }
  ws.close();
  killTree(child.pid);
  await sleep(1500);
  return { label, tCdp, tUi, logFileCreatedMs: tLog };
}

function sample(rootPid) {
  const ps = `
$all = Get-CimInstance Win32_Process | Select-Object ProcessId,ParentProcessId,Name
$ids = @(${rootPid}); $changed=$true
while($changed){$changed=$false; foreach($p in $all){ if(($ids -contains $p.ParentProcessId) -and -not ($ids -contains $p.ProcessId)){ $ids += $p.ProcessId; $changed=$true } } }
$out = foreach($p in $all){ if($ids -contains $p.ProcessId){ $g = Get-Process -Id $p.ProcessId -ErrorAction SilentlyContinue; if($g){ [pscustomobject]@{name=$p.Name; pm=$g.PrivateMemorySize64; ws=$g.WorkingSet64} } } }
$out | ConvertTo-Json -Compress`;
  const out = execFileSync("powershell", ["-NoProfile", "-Command", ps], { encoding: "utf8" });
  let rows = JSON.parse(out || "[]");
  if (!Array.isArray(rows)) rows = [rows];
  const agg = { app: [0, 0], webview: [0, 0], tools: [0, 0], other: [0, 0] };
  for (const r of rows) {
    const n = r.name.toLowerCase();
    const k =
      n === "downvid.exe"
        ? "app"
        : n === "msedgewebview2.exe"
          ? "webview"
          : /yt-dlp|ffmpeg|ffprobe|deno/.test(n)
            ? "tools"
            : "other";
    agg[k][0] += r.pm;
    agg[k][1] += r.ws;
  }
  return agg;
}
const mb = (b) => +(b / 1048576).toFixed(1);

function summarize(samples, key, idx) {
  const v = samples.map((s) => s[key][idx]);
  return { max: mb(Math.max(...v)), avg: mb(v.reduce((a, b) => a + b, 0) / v.length) };
}
const block = (s, key) => ({ privMB: summarize(s, key, 0), wsMB: summarize(s, key, 1) });

async function ramRun(root, urls) {
  const { child, t0, local } = launch(root);
  const { evaluate, ws } = await connect(local, t0);
  for (;;) {
    if (Date.now() - t0 > UI_TIMEOUT_MS) throw new Error("timeout: no answer from the app");
    try {
      await evaluate(invoke("ping"));
      break;
    } catch {
      await sleep(50);
    }
  }
  await sleep(5000);
  const idle = [];
  for (let i = 0; i < 10; i++) {
    idle.push(sample(child.pid));
    await sleep(500);
  }
  const outRoot = path.join(root, "dl");
  const settings = await evaluate(invoke("get_settings"));
  await evaluate(
    invoke("set_settings", { settings: { ...settings, maxConcurrent: 10, rateLimitKib: 300 } }),
  );
  const downloads = urls.map((url, i) => ({
    url,
    request: {
      mode: "video",
      maxHeight: 720,
      maxFps: null,
      codec: "any",
      hdr: false,
      container: "mp4",
    },
    outputDir: path.join(outRoot, String(i)),
    priority: 0,
  }));
  const rows = await evaluate(invoke("enqueue", { downloads }));
  console.error("queued", rows.length);
  const busy = [];
  const states = [];
  const tStart = Date.now();
  while (Date.now() - tStart < 60000) {
    const t1 = Date.now();
    busy.push(sample(child.pid));
    if (busy.length % 10 === 0) {
      const page = await evaluate(
        invoke("list_downloads", { filter: "all", cursor: null, limit: 50 }),
      ).catch((e) => ({ err: String(e) }));
      const items = page.items ?? page.rows ?? [];
      const c = {};
      for (const r of items) c[r.status] = (c[r.status] ?? 0) + 1;
      states.push(c);
    }
    await sleep(Math.max(0, 1000 - (Date.now() - t1)));
  }
  const result = {
    idle: { app: block(idle, "app"), webview: block(idle, "webview") },
    busy: {
      samples: busy.length,
      app: block(busy, "app"),
      webview: block(busy, "webview"),
      tools: block(busy, "tools"),
    },
    states,
  };
  ws.close();
  killTree(child.pid);
  await sleep(1500);
  return result;
}

const root0 = fs.mkdtempSync(path.join(os.tmpdir(), "dvperf-"));
try {
  if (mode === "startup") {
    const first = [];
    const next = [];
    for (let i = 0; i < 5; i++) {
      const root = path.join(root0, "fresh" + i);
      first.push(await startupRun("first", root));
      next.push(await startupRun("next", root));
    }
    console.log(
      JSON.stringify(
        {
          first,
          next,
          medFirstUi: median(first.map((r) => r.tUi)),
          medNextUi: median(next.map((r) => r.tUi)),
        },
        null,
        1,
      ),
    );
  } else {
    const url = "https://www.youtube.com/watch?v=aqz-KE-bpKQ";
    console.log(
      JSON.stringify(await ramRun(path.join(root0, "ram"), Array(10).fill(url)), null, 1),
    );
  }
} catch (e) {
  console.error("ERROR", e);
  process.exitCode = 1;
} finally {
  for (const pid of spawned) killTree(pid);
  await sleep(2000);
  try {
    fs.rmSync(root0, { recursive: true, force: true });
  } catch (e) {
    console.error("cleanup:", e.code);
  }
}
