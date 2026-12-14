import { analyze, waitDone, waitRow } from "../flows.mjs";
import { expect, ffprobe, listFiles, newFiles } from "../lib.mjs";

export default {
  name: "04 Audio tab: MP3, mp3 file",
  async run({ ui, outDir, ffprobeExe, src }) {
    const before = listFiles(outDir);
    // Real Ctrl+V outside text fields: the page opens the analysis of the pasted link by itself.
    await analyze(ui, src.short.url, { paste: true });
    await ui.click("tab", "Audio", { scope: "dialog[open]" });
    expect(
      (await ui.eval(
        `document.querySelector('dialog[open] [role=tab][aria-selected=true]').innerText`,
      )) === "Audio",
      "the Audio tab is not selected",
    );
    await ui.click("radio", { re: "^MP3" }, { scope: "dialog[open]" });
    await ui.click("button", "Download", { scope: "dialog[open]" });
    await ui.waitFor("document.querySelector('dialog[open]') === null", "dialog closed");

    const first = await waitRow(ui, src.short.title, "the row appears");
    expect(/MP3/.test(first), `the row does not show MP3: ${first}`);
    await waitDone(ui, "audio download completed");

    const files = newFiles(outDir, before);
    const mp3 = files.filter((f) => /\.mp3$/i.test(f.rel));
    expect(mp3.length === 1, `expected 1 mp3 file, found ${JSON.stringify(files)}`);
    const probe = ffprobe(mp3[0].abs, ffprobeExe);
    expect(probe.format.format_name === "mp3", `unexpected format: ${probe.format.format_name}`);
    expect(
      !probe.streams.some((s) => s.codec_type === "video" && s.disposition?.attached_pic !== 1),
      "the mp3 file contains a video track",
    );
    await ui.clearRows();
  },
};
