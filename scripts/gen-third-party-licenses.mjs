// Generates licenses/THIRD-PARTY-LIBRARIES.txt: the license texts and copyright notices of the Rust crates and
// npm packages downVID depends on. Run it after changing dependencies: node scripts/gen-third-party-licenses.mjs
//
// A few packages are published without a license file. Their text, copied from the upstream repository, lives in
// scripts/license-supplements/<package name>.txt; the script fails when a package has neither.
import { execFileSync, execSync } from "node:child_process";
import { createHash } from "node:crypto";
import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

const repo = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
const LICENSE_FILE = /^(licen[sc]e|copying|notice|unlicense|copyright)/i;
const MAX = 64 * 1024 * 1024;

const supplementalDir = path.join(repo, "scripts", "license-supplements");

function readText(file) {
  return fs.readFileSync(file, "utf8").replace(/\r\n/g, "\n").trim();
}

/** License files found in the package directory, plus `extra` (Cargo's `license-file`), else the supplemental text. */
function licenseTexts(name, dir, extra) {
  const files = fs
    .readdirSync(dir)
    .filter((n) => LICENSE_FILE.test(n) && fs.statSync(path.join(dir, n)).isFile())
    .sort()
    .map((n) => path.join(dir, n));
  if (extra && fs.existsSync(extra) && !files.includes(extra)) files.push(extra);
  const texts = files.map(readText).filter(Boolean);
  if (texts.length) return texts;
  const supplemental = path.join(supplementalDir, `${name}.txt`);
  return fs.existsSync(supplemental) ? [readText(supplemental)] : [];
}

/** Rust: every crate the application links for Windows (normal and build dependencies, no dev ones). */
function rustPackages() {
  const meta = JSON.parse(
    execFileSync(
      "cargo",
      [
        "metadata",
        "--format-version",
        "1",
        "--locked",
        "--filter-platform",
        "x86_64-pc-windows-msvc",
      ],
      { cwd: path.join(repo, "src-tauri"), maxBuffer: MAX, encoding: "utf8" },
    ),
  );
  const byId = new Map(meta.packages.map((p) => [p.id, p]));
  const nodes = new Map(meta.resolve.nodes.map((n) => [n.id, n]));
  const root = meta.packages.find((p) => p.name === "downvid" && p.source === null);
  const seen = new Set();
  const stack = [root.id];
  while (stack.length) {
    const id = stack.pop();
    if (seen.has(id)) continue;
    seen.add(id);
    for (const dep of nodes.get(id).deps) {
      if (dep.dep_kinds.some((k) => k.kind !== "dev")) stack.push(dep.pkg);
    }
  }
  return [...seen]
    .map((id) => byId.get(id))
    .filter((p) => p.source !== null)
    .map((p) => ({
      name: p.name,
      version: p.version,
      license: p.license ?? "see the texts below",
      url: p.repository ?? p.homepage ?? `https://crates.io/crates/${p.name}`,
      texts: licenseTexts(
        p.name,
        path.dirname(p.manifest_path),
        p.license_file && path.resolve(path.dirname(p.manifest_path), p.license_file),
      ),
    }));
}

/** npm: production dependencies only. */
function npmPackages() {
  const out = execSync("pnpm licenses list --prod --json", {
    cwd: repo,
    maxBuffer: MAX,
    encoding: "utf8",
  });
  const list = [];
  for (const [license, items] of Object.entries(JSON.parse(out))) {
    for (const item of items) {
      for (const [i, dir] of (item.paths ?? []).entries()) {
        list.push({
          name: item.name,
          version: JSON.parse(fs.readFileSync(path.join(dir, "package.json"), "utf8")).version,
          license,
          url: item.homepage ?? `https://www.npmjs.com/package/${item.name}`,
          texts: licenseTexts(item.name, dir),
        });
      }
    }
  }
  return list;
}

function section(title, packages) {
  packages.sort((a, b) => a.name.localeCompare(b.name) || a.version.localeCompare(b.version));
  // Identical texts are printed once, followed by the packages they apply to.
  const groups = new Map();
  for (const p of packages) {
    for (const text of p.texts) {
      const key = createHash("sha256").update(text).digest("hex");
      if (!groups.has(key)) groups.set(key, { text, packages: [] });
      groups.get(key).packages.push(p);
    }
  }
  const line = "=".repeat(100);
  let out = `${line}\n${title}\n${line}\n\n`;
  out += packages.map((p) => `${p.name} ${p.version} (${p.license}) ${p.url}`).join("\n");
  out += "\n\n";
  for (const g of groups.values()) {
    out += `${"-".repeat(100)}\n`;
    out += `${[...new Set(g.packages.map((p) => `${p.name} ${p.version}`))].join(", ")}\n`;
    out += `${"-".repeat(100)}\n\n${g.text}\n\n`;
  }
  return out;
}

const rust = rustPackages();
const npm = npmPackages();
const missing = [...rust, ...npm].filter((p) => p.texts.length === 0);
if (missing.length) {
  console.error(
    `No license text for: ${missing.map((p) => `${p.name} ${p.version}`).join(", ")}.\n` +
      "Copy it from the upstream repository to scripts/license-supplements/<package name>.txt.",
  );
  process.exit(1);
}
const header =
  "Third-party libraries used by downVID\n\n" +
  "downVID itself is released under the MIT License (see LICENSE). This file reproduces the license texts and\n" +
  "copyright notices of its dependencies: every Rust crate in the Windows dependency graph (build dependencies\n" +
  "included) and every npm package listed under dependencies. Some of them are build tools that do not end up\n" +
  "in the executable; they are listed anyway. Generated by scripts/gen-third-party-licenses.mjs from the lock\n" +
  "files; do not edit it by hand.\n\n";
const dest = path.join(repo, "licenses", "THIRD-PARTY-LIBRARIES.txt");
fs.writeFileSync(dest, header + section("Rust crates", rust) + section("npm packages", npm));
console.log(`${rust.length} crates, ${npm.length} npm packages -> ${path.relative(repo, dest)}`);
