// Runner for the end-to-end tests of the real UI.
// Usage: node tests/e2e/run.mjs [--only 02,05] [--exe path\downvid.exe]
// Starts downvid.exe with temporary APPDATA/LOCALAPPDATA/WEBVIEW2_USER_DATA_FOLDER, runs the scenarios
// in tests/e2e/scenarios/*.mjs by driving the real window over CDP, and prints the summary.
// Exit code: 0 if all scenarios pass and the page threw no exception, 1 otherwise, 2 for wrong arguments.
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";
import {
  closeSettings,
  openSettings,
  pickSources,
  restoreClipboard,
  saveSettings,
} from "./flows.mjs";
import { App, killTree, sleep, Ui } from "./lib.mjs";

const here = path.dirname(fileURLToPath(import.meta.url));
const repo = path.resolve(here, "..", "..");
const args = process.argv.slice(2);
const opt = (name) => {
  const i = args.indexOf(name);
  return i >= 0 ? args[i + 1] : undefined;
};
const exe = path.resolve(
  opt("--exe") ??
    process.env.DV_EXE ??
    path.join(repo, "src-tauri", "target", "release", "downvid.exe"),
);
const only = opt("--only")
  ?.split(/[,\s]+/)
  .filter(Boolean)
  .map((o) => (/^\d$/.test(o) ? `0${o}` : o));
const scenarioFiles = fs
  .readdirSync(path.join(here, "scenarios"))
  .filter((f) => f.endsWith(".mjs"))
  .sort();
const unknown = only?.filter((o) => !scenarioFiles.some((f) => f.startsWith(o))) ?? [];
if (only && (only.length === 0 || unknown.length > 0)) {
  console.error(`--only matches no scenario: ${unknown.join(", ") || "(empty)"}`);
  process.exit(2);
}
const ffprobeExe = path.join(repo, "src-tauri", "binaries", "ffmpeg", "ffprobe.exe");

if (!fs.existsSync(exe)) {
  console.error(`Executable not found: ${exe} (build it with "pnpm tauri build --no-bundle")`);
  process.exit(2);
}

const root = fs.mkdtempSync(path.join(os.tmpdir(), "dve2e-"));
const outDir = path.join(root, "downloads");
fs.mkdirSync(outDir, { recursive: true });
const app = new App(exe, root);
const ui = new Ui(app);
const ytdlpExe = path.join(repo, "src-tauri", "binaries", "yt-dlp-x86_64-pc-windows-msvc.exe");
const src = pickSources(ytdlpExe);
console.log(`Test sources: ${src.label}`);
const notes = [];
const ctx = { app, ui, outDir, ffprobeExe, root, src, notes };
const results = [];
const t0 = Date.now();

async function step(name, fn) {
  const s = Date.now();
  process.stdout.write(`> ${name}\n`);
  try {
    await fn();
    results.push({ name, ok: true, ms: Date.now() - s });
    console.log(`  OK  (${((Date.now() - s) / 1000).toFixed(1)} s)`);
  } catch (e) {
    results.push({ name, ok: false, ms: Date.now() - s, error: String(e.message ?? e) });
    console.log(`  FAILED (${((Date.now() - s) / 1000).toFixed(1)} s): ${e.message ?? e}`);
    try {
      const snippet = (await ui.text()).replace(/\s+/g, " ").slice(0, 400);
      console.log(`  page: ${snippet}`);
      // Closes any dialog left open so it does not contaminate the next scenario.
      for (let i = 0; i < 3 && (await ui.eval("!!document.querySelector('dialog[open]')")); i++) {
        await ui.escape();
        await sleep(300);
      }
      if (await ui.exists("button", { re: "^Back to downloads$" })) {
        await closeSettings(ui);
      }
    } catch {
      /* the page may not respond */
    }
  }
}

async function baseline() {
  // Temporary download folder and no automatic yt-dlp update (non-deterministic network).
  await openSettings(ui);
  await ui.type("textbox", "Download folder", outDir);
  await ui.waitElement("checkbox", "Update yt-dlp automatically");
  const auto = await ui.eval(`${ui.find("checkbox", "Update yt-dlp automatically")}[0].checked`);
  if (auto) {
    await ui.click("checkbox", "Update yt-dlp automatically");
  }
  await saveSettings(ui);
  await closeSettings(ui);
}

try {
  await app.start();
  await step("00 Setup: temporary folder and yt-dlp without automatic update", baseline);
  // Without the temporary folder the scenarios would download into the user's real one.
  if (!results[0].ok) throw new Error("setup failed, scenarios not run");
  for (const f of scenarioFiles) {
    if (only && !only.some((o) => f.startsWith(o))) continue;
    const mod = (await import(pathToFileURL(path.join(here, "scenarios", f)).href)).default;
    await step(mod.name, () => mod.run(ctx));
  }
} catch (e) {
  results.push({ name: "Run aborted", ok: false, ms: 0, error: String(e.message ?? e) });
  console.log(`FATAL ERROR: ${e.message ?? e}`);
} finally {
  const errors = app.pageErrors;
  app.stop();
  restoreClipboard();
  await sleep(1500);
  // To be safe: no process left behind.
  if (app.child) killTree(app.child.pid);
  for (let i = 0; i < 5; i++) {
    try {
      fs.rmSync(root, { recursive: true, force: true });
      break;
    } catch {
      await sleep(1500);
    }
  }
  const ok = results.filter((r) => r.ok).length;
  console.log("\n===== E2E summary =====");
  console.log(`Sources: ${src.label}`);
  for (const r of results) {
    console.log(
      `${r.ok ? "PASS" : "FAIL"}  ${(r.ms / 1000).toFixed(1).padStart(6)} s  ${r.name}${r.ok ? "" : `\n        ${r.error}`}`,
    );
  }
  for (const n of notes) console.log(`NOTE ${n}`);
  console.log(`\n${ok}/${results.length} passed in ${((Date.now() - t0) / 1000).toFixed(0)} s`);
  if (errors.length)
    console.log(
      `Unhandled JavaScript exceptions in the page: ${errors.length}\n  ${errors.slice(0, 5).join("\n  ")}`,
    );
  console.log(
    fs.existsSync(root)
      ? `WARNING: temporary folder not deleted: ${root}`
      : "Temporary folder deleted.",
  );
  process.exitCode = ok === results.length && results.length > 0 && errors.length === 0 ? 0 : 1;
}
