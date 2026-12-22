// Steps reusable by the scenarios: they all act on the UI (English texts).
import { spawnSync } from "node:child_process";
import { expect, sleep } from "./lib.mjs";

// Test sources, all taken from tests/regress-urls.txt (public, short content).
// YouTube is used by default; if from this network YouTube asks for a login ("Sign in to confirm you're not a bot",
// checked with yt-dlp alone) it falls back to equivalent non-YouTube sources and says so in the summary.
const YOUTUBE = {
  label: "YouTube",
  short: {
    url: "https://www.youtube.com/watch?v=jNQXAC9IVRw",
    title: /Me at the zoo/,
    // The video tops out at 240p (320x240).
    quality: /240/,
    height: 240,
  },
  // Big Buck Bunny 60 fps, 10 min: long enough to pause it with a speed limit.
  long: {
    url: "https://www.youtube.com/watch?v=aqz-KE-bpKQ",
    title: /Big Buck Bunny/,
    quality: /720/,
  },
  playlist: { url: "https://www.youtube.com/@blenderstudio/shorts", audio: false },
};
const FALLBACK = {
  label: "PeerTube/Commons/SoundCloud (YouTube unreachable)",
  short: {
    url: "https://framatube.org/w/9c9de5e8-0a1e-484a-b099-e80766180a6d",
    title: /What is PeerTube/,
    quality: /360/,
    height: 360,
  },
  long: {
    url: "https://commons.wikimedia.org/wiki/File:Big_Buck_Bunny_4K.webm",
    title: /Big Buck Bunny/,
    quality: /360/,
  },
  playlist: { url: "https://soundcloud.com/forss/sets/soulhack", audio: true },
};

/** Does YouTube answer yt-dlp on its own? */
export function youtubeWorks(ytdlpExe) {
  const r = spawnSync(
    ytdlpExe,
    [
      "--ignore-config",
      "--no-plugin-dirs",
      "--skip-download",
      "--no-warnings",
      "--print",
      "id",
      YOUTUBE.short.url,
    ],
    { encoding: "utf8", timeout: 90000 },
  );
  return r.status === 0 && r.stdout.trim() === "jNQXAC9IVRw";
}
export const pickSources = (ytdlpExe) => (youtubeWorks(ytdlpExe) ? YOUTUBE : FALLBACK);

/** Pastes a link into the top bar and presses the button (Analyze, or Download with Smart Mode). */
export async function submitUrl(ui, url, button = "Analyze") {
  await ui.type("textbox", "Link to download", url);
  await ui.click("button", button);
}

const powershell = (command, env = {}) =>
  spawnSync("powershell", ["-NoProfile", "-Command", command], {
    encoding: "utf8",
    env: { ...process.env, ...env },
  });

let savedClipboard = null;

/** Puts back the text that was in the clipboard before `pasteUrl` (other content cannot be restored). */
export function restoreClipboard() {
  if (!savedClipboard) return;
  powershell(
    "Set-Clipboard -Value ([Text.Encoding]::UTF8.GetString([Convert]::FromBase64String($env:DVE2E_CLIPBOARD)))",
    { DVE2E_CLIPBOARD: savedClipboard },
  );
  savedClipboard = null;
}

/** Real Ctrl+V outside text fields: copies the link to the clipboard and pastes it into the page. */
export async function pasteUrl(ui, url) {
  savedClipboard ??= powershell(
    "[Convert]::ToBase64String([Text.Encoding]::UTF8.GetBytes([string](Get-Clipboard -Raw)))",
  ).stdout.trim();
  const r = powershell(`Set-Clipboard -Value '${url}'`);
  expect(r.status === 0, "Set-Clipboard failed");
  // Drops the focus from any field so the paste lands on a non-editable area.
  await ui.eval("document.activeElement?.blur?.()");
  await ui.app.cdp.send("Input.dispatchKeyEvent", {
    type: "rawKeyDown",
    key: "v",
    code: "KeyV",
    windowsVirtualKeyCode: 86,
    modifiers: 2,
    commands: ["paste"],
  });
  await ui.app.cdp.send("Input.dispatchKeyEvent", {
    type: "keyUp",
    key: "v",
    code: "KeyV",
    windowsVirtualKeyCode: 86,
    modifiers: 2,
  });
}

/** Opens the analysis dialog and waits for the qualities (or the error). */
export async function analyze(ui, url, { paste = false, skipSubmit = false } = {}) {
  if (skipSubmit) {
    /* the link has already been submitted */
  } else if (paste) await pasteUrl(ui, url);
  else await submitUrl(ui, url);
  await ui.waitElement("dialog", null);
  await ui.waitFor(
    `document.querySelector('dialog[open] [role=radiogroup]') || document.querySelector('dialog[open] [role=alert]') || document.querySelector('dialog[open] [role=tablist]') || document.querySelector('dialog[open] [role=group][aria-label="Playlist items"]')`,
    "end of the analysis",
    240000,
  );
  const alert = await ui.eval(
    `document.querySelector('dialog[open] [role=alert]')?.innerText ?? null`,
  );
  expect(alert === null, `analysis failed: ${alert}`);
}

/** Waits for a row matching `re` (row text) and returns its text. */
export async function waitRow(ui, re, what, timeout = 180000) {
  let found = null;
  await ui.waitFor(
    `(() => { const t = ${ui.find("listitem")}.map((e) => e.innerText).find((x) => new RegExp(${JSON.stringify(re.source)}, ${JSON.stringify(re.flags)}).test(x)); window.__e2e_row = t ?? null; return !!t; })()`,
    what,
    timeout,
    500,
  );
  found = await ui.eval("window.__e2e_row");
  return found;
}

/** Fails immediately if a row goes to Error. */
export async function waitDone(ui, what, timeout = 240000, rowRe = /Completed/) {
  const t0 = Date.now();
  while (Date.now() - t0 < timeout) {
    const rows = await ui.rows();
    const err = rows.find((r) => /\bError\b/.test(r.text) && !/Completed/.test(r.text));
    if (err) throw new Error(`${what}: row in error: ${err.text.replace(/\s+/g, " ")}`);
    const done = rows.find((r) => rowRe.test(r.text));
    if (done) return done.text;
    await sleep(500);
  }
  throw new Error(`timeout waiting for: ${what}`);
}

/** Polls the rows until `count` of them match `re`. */
export async function waitRows(ui, re, count, what, timeout = 240000) {
  const t0 = Date.now();
  let rows = [];
  while (Date.now() - t0 < timeout) {
    rows = (await ui.rows()).filter((r) => re.test(r.text));
    const err = (await ui.rows()).find(
      (r) => /\bError\b/.test(r.text) && !/Completed/.test(r.text),
    );
    if (err) throw new Error(`${what}: row in error: ${err.text.replace(/\s+/g, " ")}`);
    if (rows.length >= count) return rows;
    await sleep(500);
  }
  throw new Error(`timeout waiting for: ${what} (${rows.length}/${count})`);
}

/** Goes to Settings and back. */
export async function openSettings(ui) {
  await ui.click("button", { re: "^Settings$" });
  await ui.waitElement("button", { re: "^Back to downloads$" });
}
export async function closeSettings(ui) {
  await ui.click("button", { re: "^Back to downloads$" });
  await ui.waitElement("textbox", { re: "^Link to download$" });
}

/** Saves the settings and waits for the confirmation. */
export async function saveSettings(ui) {
  await ui.click("button", { re: "^Save$" });
  await ui.waitElement("button", { re: "^Save$" });
  await ui.waitFor(`/Settings saved/.test(document.body.innerText)`, "save confirmation");
}
