import fs from "node:fs";
import { analyze, waitDone, waitRow } from "../flows.mjs";
import { expect, ffprobe, listFiles, newFiles } from "../lib.mjs";

export default {
  name: "02 Short link: Analyze, source quality as MP4, Download, Completed, mp4 file",
  async run({ ui, outDir, ffprobeExe, src }) {
    const before = listFiles(outDir);
    await analyze(ui, src.short.url);
    const dialogText = await ui.eval(`document.querySelector('dialog[open]').innerText`);
    expect(dialogText.includes("Link analysis"), "analysis dialog title missing");
    expect(src.short.title.test(dialogText), "video title missing in the dialog");
    const labels = await ui.eval(
      `${ui.find("radio", null, "dialog[open]")}.map((r) => r.closest('label').innerText.replace(/\\s+/g, ' '))`,
    );
    expect(labels.length >= 2, `too few qualities listed: ${JSON.stringify(labels)}`);
    expect(
      labels.some((l) => src.short.quality.test(l)),
      `quality ${src.short.quality} missing: ${JSON.stringify(labels)}`,
    );

    await ui.click("radio", { re: src.short.quality.source }, { scope: "dialog[open]" });
    // The MP4 container is the default.
    const container = await ui.eval(`document.querySelector('dialog[open] select').value`);
    expect(container === "mp4", `unexpected default container: ${container}`);
    await ui.click("button", "Download", { scope: "dialog[open]" });
    await ui.waitFor(
      "document.querySelector('dialog[open]') === null",
      "dialog closed after Download",
    );

    const first = await waitRow(ui, src.short.title, "the row appears");
    expect(src.short.quality.test(first), `the row does not show ${src.short.height}: ${first}`);
    const text = await waitDone(ui, "download completed");
    expect(/Completed/.test(text), "Completed status missing");

    const files = newFiles(outDir, before).filter((f) => /\.mp4$/i.test(f.rel));
    expect(
      files.length === 1,
      `expected 1 mp4 file, found ${JSON.stringify(newFiles(outDir, before))}`,
    );
    const probe = ffprobe(files[0].abs, ffprobeExe);
    expect(/mp4/.test(probe.format.format_name), `unexpected format: ${probe.format.format_name}`);
    const v = probe.streams.find((s) => s.codec_type === "video");
    expect(
      v && v.height === src.short.height,
      `expected video height ${src.short.height}, got ${v?.height}`,
    );
    expect(
      probe.streams.some((s) => s.codec_type === "audio"),
      "audio track missing",
    );
    expect(fs.statSync(files[0].abs).size > 10000, "file too small");

    // The file opens only if the row says so: the buttons of a completed download.
    const rows = await ui.rows();
    expect(
      rows[0].buttons.some((b) => b.startsWith("Open:")),
      "Open button missing",
    );
    const usual = await ui.rowBox();
    expect(usual.height >= 101 && usual.outside === 0, `row box: ${JSON.stringify(usual)}`);
    const tall = await ui.rowBox(200);
    expect(
      tall.height > 200 && tall.outside === 0 && !tall.overlap,
      `the row does not grow with its content: ${JSON.stringify(tall)}`,
    );
    await ui.clearRows();
    expect((await ui.rows()).length === 0, "the list should be empty after removal");
  },
};
