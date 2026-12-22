// Library for the end-to-end tests of the real UI.
// Starts downvid.exe with temporary profiles and drives it over CDP (WebView2), like scripts/perf.mjs.
import { spawn, spawnSync } from "node:child_process";
import fs from "node:fs";
import path from "node:path";

export const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

export function killTree(pid) {
  spawnSync("taskkill", ["/PID", String(pid), "/T", "/F"], { stdio: "ignore" });
}

function findPortFile(dir) {
  const stack = [dir];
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

/** CDP connection to a page. */
async function connectCdp(wsUrl, onException) {
  const ws = new WebSocket(wsUrl);
  await new Promise((res, rej) => {
    ws.onopen = res;
    ws.onerror = rej;
  });
  let id = 0;
  const pending = new Map();
  ws.onmessage = (m) => {
    const d = JSON.parse(m.data);
    if (d.id && pending.has(d.id)) {
      pending.get(d.id)(d);
      pending.delete(d.id);
    } else if (d.method === "Runtime.exceptionThrown") {
      onException?.(d.params.exceptionDetails?.exception?.description ?? "exception");
    }
  };
  ws.onclose = () => {
    for (const settle of pending.values()) settle({ error: { message: "connection closed" } });
    pending.clear();
  };
  const send = (method, params = {}) =>
    new Promise((res, rej) => {
      if (ws.readyState !== WebSocket.OPEN) {
        rej(new Error(`${method}: connection closed`));
        return;
      }
      const i = ++id;
      pending.set(i, (d) =>
        d.error ? rej(new Error(`${method}: ${d.error.message}`)) : res(d.result),
      );
      ws.send(JSON.stringify({ id: i, method, params }));
    });
  await send("Runtime.enable");
  return { send, close: () => ws.close() };
}

/** The app process with its temporary data. */
export class App {
  constructor(exe, root) {
    this.exe = exe;
    this.root = root;
    this.appdata = path.join(root, "appdata");
    this.local = path.join(root, "local");
    this.wv2 = path.join(root, "wv2");
    this.child = null;
    this.cdp = null;
    this.pageErrors = [];
  }

  async start() {
    fs.mkdirSync(this.appdata, { recursive: true });
    fs.mkdirSync(this.local, { recursive: true });
    const stale = findPortFile(this.wv2);
    if (stale) fs.rmSync(stale, { force: true });
    this.child = spawn(this.exe, [], {
      env: {
        ...process.env,
        APPDATA: this.appdata,
        LOCALAPPDATA: this.local,
        WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS: "--remote-debugging-port=0",
        WEBVIEW2_USER_DATA_FOLDER: this.wv2,
      },
      stdio: "ignore",
    });
    const t0 = Date.now();
    let file = null;
    while (Date.now() - t0 < 40000) {
      const f = findPortFile(this.wv2);
      if (f) {
        const lines = fs.readFileSync(f, "utf8").split("\n");
        if (lines.length >= 2 && lines[1].trim()) {
          file = f;
          break;
        }
      }
      if (this.child.exitCode !== null)
        throw new Error("the app exited immediately (is another downVID already running?)");
      await sleep(50);
    }
    if (!file) throw new Error("DevToolsActivePort missing");
    const port = fs.readFileSync(file, "utf8").split("\n")[0].trim();
    let target = null;
    while (Date.now() - t0 < 40000 && !target) {
      try {
        const list = await (await fetch(`http://127.0.0.1:${port}/json`)).json();
        target = list.find((t) => t.type === "page" && !t.url.startsWith("devtools"));
      } catch {
        /* not ready yet */
      }
      if (!target) await sleep(50);
    }
    if (!target) throw new Error("main window page not found");
    this.cdp = await connectCdp(target.webSocketDebuggerUrl, (e) => this.pageErrors.push(e));
    // Waits for React to mount the UI.
    const ui = new Ui(this);
    await ui.waitFor("document.getElementById('root')?.children.length > 0", "UI mounted", 30000);
  }

  stop() {
    try {
      this.cdp?.close();
    } catch {
      /* already closed */
    }
    this.cdp = null;
    if (this.child) killTree(this.child.pid);
    this.child = null;
  }

  async restart() {
    this.stop();
    await sleep(2500);
    await this.start();
  }
}

// Functions injected into the page to find elements by role and accessible name.
const PAGE_HELPERS = `
(() => {
  if (window.__e2e) return;
  const ROLES = {
    button: 'button, [role=button]',
    tab: '[role=tab]',
    radio: 'input[type=radio]',
    checkbox: 'input[type=checkbox]:not([role=switch])',
    switch: '[role=switch]',
    textbox: 'input:not([type=checkbox]):not([type=radio]):not([type=number])',
    spinbutton: 'input[type=number]',
    combobox: 'select',
    listitem: '[role=listitem]',
    dialog: 'dialog[open]',
  };
  const visible = (el) => el.getClientRects().length > 0 && getComputedStyle(el).visibility !== 'hidden';
  const nameOf = (el) => {
    const al = el.getAttribute('aria-label');
    if (al) return al.trim();
    const lb = el.labels && el.labels[0];
    if (lb) return lb.innerText.trim();
    return (el.innerText ?? el.value ?? '').trim();
  };
  const matches = (name, spec) => {
    if (spec == null) return true;
    if (spec.re) return new RegExp(spec.re, spec.flags || '').test(name);
    return name === spec.text;
  };
  window.__e2e = {
    find(role, spec, scope) {
      const root = scope ? document.querySelector(scope) : document;
      if (!root) return [];
      return [...root.querySelectorAll(ROLES[role] || role)].filter((el) => visible(el) && matches(nameOf(el), spec));
    },
    nameOf,
    visible,
  };
})();`;

/** Actions on the UI as the user would perform them. */
export class Ui {
  constructor(app) {
    this.app = app;
  }

  async eval(expression) {
    const r = await this.app.cdp.send("Runtime.evaluate", {
      expression,
      awaitPromise: true,
      returnByValue: true,
    });
    if (r.exceptionDetails) {
      throw new Error(
        r.exceptionDetails.exception?.description ?? JSON.stringify(r.exceptionDetails),
      );
    }
    return r.result.value;
  }

  async helpers() {
    await this.eval(PAGE_HELPERS);
  }

  async waitFor(expression, what, timeout = 15000, interval = 150) {
    const t0 = Date.now();
    for (;;) {
      try {
        const v = await this.eval(`(() => { ${PAGE_HELPERS}; return !!(${expression}); })()`);
        if (v) return v;
      } catch {
        /* the page may be mid-transition */
      }
      if (Date.now() - t0 > timeout) {
        throw new Error(`timeout (${timeout} ms) waiting for: ${what}`);
      }
      await sleep(interval);
    }
  }

  /** Expression that looks up elements: `spec` is a string (exact name) or { re, flags }. */
  find(role, spec, scope) {
    const s = typeof spec === "string" ? { text: spec } : (spec ?? null);
    return `(window.__e2e.find(${JSON.stringify(role)}, ${JSON.stringify(s)}, ${JSON.stringify(scope ?? null)}))`;
  }

  async exists(role, spec, scope) {
    await this.helpers();
    return this.eval(`${this.find(role, spec, scope)}.length > 0`);
  }

  async waitElement(role, spec, { scope, timeout = 15000 } = {}) {
    await this.waitFor(
      `${this.find(role, spec, scope)}.length > 0`,
      `${role} ${JSON.stringify(spec)}`,
      timeout,
    );
  }

  /** Mouse click (real input events) on the center of the element. */
  async click(role, spec, { scope, timeout = 15000 } = {}) {
    await this.waitElement(role, spec, { scope, timeout });
    const pos = await this.eval(`(() => {
      const el = ${this.find(role, spec, scope)}[0];
      if (el.disabled) return { disabled: true };
      el.scrollIntoView({ block: 'center', inline: 'center' });
      const r = el.getBoundingClientRect();
      return { x: r.x + r.width / 2, y: r.y + r.height / 2 };
    })()`);
    if (pos.disabled) throw new Error(`${role} ${JSON.stringify(spec)} is disabled`);
    const base = { x: pos.x, y: pos.y, button: "left", clickCount: 1 };
    await this.app.cdp.send("Input.dispatchMouseEvent", { ...base, type: "mouseMoved" });
    await this.app.cdp.send("Input.dispatchMouseEvent", { ...base, type: "mousePressed" });
    await this.app.cdp.send("Input.dispatchMouseEvent", { ...base, type: "mouseReleased" });
  }

  async key(key, { code = key, vk = 0, modifiers = 0 } = {}) {
    const p = { key, code, windowsVirtualKeyCode: vk, nativeVirtualKeyCode: vk, modifiers };
    await this.app.cdp.send("Input.dispatchKeyEvent", { type: "rawKeyDown", ...p });
    await this.app.cdp.send("Input.dispatchKeyEvent", { type: "keyUp", ...p });
  }
  tab(shift = false) {
    return this.key("Tab", { vk: 9, modifiers: shift ? 8 : 0 });
  }
  escape() {
    return this.key("Escape", { vk: 27 });
  }

  /** Replaces a field's content: selects it and inserts the text as if typed. */
  async type(role, spec, text, opts = {}) {
    await this.click(role, spec, opts);
    await this.eval(`${this.find(role, spec, opts.scope)}[0].select()`);
    if (text === "") await this.key("Delete", { code: "Delete", vk: 46 });
    else await this.app.cdp.send("Input.insertText", { text });
  }

  /** Picks a menu option (by value) by emitting the `change` event. */
  async choose(spec, value) {
    await this.waitElement("combobox", spec);
    await this.eval(`(() => {
      const el = ${this.find("combobox", spec)}[0];
      Object.getOwnPropertyDescriptor(HTMLSelectElement.prototype, 'value').set.call(el, ${JSON.stringify(value)});
      el.dispatchEvent(new Event('change', { bubbles: true }));
    })()`);
  }

  text() {
    return this.eval("document.body.innerText");
  }

  /** The rows of the downloads list (text and button names). */
  async rows() {
    await this.helpers();
    return this.eval(`${this.find("listitem")}.map((el) => ({
      text: el.innerText,
      buttons: [...el.querySelectorAll('button')].map((b) => b.getAttribute('aria-label') || b.innerText),
    }))`);
  }

  /**
   * Adds a tall block to the first row (standing for a long error text) and reports whether the row
   * box still contains its content and buttons. The block is removed again.
   */
  async rowBox(extraHeight = 0) {
    await this.helpers();
    return this.eval(`(async () => {
      const row = ${this.find("listitem")}[0];
      const column = row.querySelector('button').parentElement.previousElementSibling;
      const probe = column.appendChild(document.createElement('div'));
      probe.style.cssText = 'height:${extraHeight}px;flex:none';
      await new Promise((r) => setTimeout(r, 200));
      const box = row.getBoundingClientRect();
      const next = row.parentElement.nextElementSibling?.getBoundingClientRect();
      const outside = [...row.querySelectorAll('button'), ...column.children].filter((el) => {
        const r = el.getBoundingClientRect();
        return r.top < box.top - 0.5 || r.bottom > box.bottom + 0.5;
      }).length;
      probe.remove();
      return { height: box.height, outside, overlap: !!next && next.top < box.bottom - 0.5 };
    })()`);
  }

  /** Removes all rows from the list (without deleting the files). */
  async clearRows() {
    for (let guard = 0; guard < 30; guard++) {
      await this.helpers();
      const has = await this.eval(`${this.find("button", { re: "^Remove: " })}.length`);
      if (!has) return;
      const before = (await this.rows()).length;
      await this.click("button", { re: "^Remove: " });
      await this.click("button", { re: "^Remove$" }, { scope: "dialog[open]" });
      await this.waitFor("document.querySelector('dialog[open]') === null", "dialog closed");
      // Removal is asynchronous: wait for the row to disappear before the next round.
      await this.waitFor(
        `${this.find("listitem")}.length < ${before}`,
        "row removed from the list",
      );
    }
  }
}

export function ffprobe(file, ffprobeExe) {
  const r = spawnSync(
    ffprobeExe,
    ["-v", "error", "-show_format", "-show_streams", "-of", "json", file],
    { encoding: "utf8" },
  );
  if (r.status !== 0) throw new Error(`ffprobe failed on ${file}: ${r.stderr}`);
  return JSON.parse(r.stdout);
}

/** All files under a folder (relative path -> size). */
export function listFiles(dir) {
  const out = new Map();
  const walk = (d) => {
    let ents = [];
    try {
      ents = fs.readdirSync(d, { withFileTypes: true });
    } catch {
      return;
    }
    for (const e of ents) {
      const p = path.join(d, e.name);
      if (e.isDirectory()) walk(p);
      else out.set(path.relative(dir, p), fs.statSync(p).size);
    }
  };
  walk(dir);
  return out;
}

/** Files that appeared since a previous snapshot, excluding yt-dlp temporaries. */
export function newFiles(dir, before) {
  return [...listFiles(dir).entries()]
    .filter(([f]) => !before.has(f) && !/\.(part|ytdl|temp)(\.|$)|\.part-Frag|\.f\d+\./i.test(f))
    .map(([f, size]) => ({ rel: f, abs: path.join(dir, f), size }));
}

export class Assertion extends Error {}
export function expect(cond, message) {
  if (!cond) throw new Assertion(message);
}
