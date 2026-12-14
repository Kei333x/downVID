import fs from "node:fs";
import path from "node:path";
import { submitUrl, waitDone, waitRow } from "../flows.mjs";
import { expect, listFiles, newFiles } from "../lib.mjs";

export default {
  name: "07 Smart Mode: Download without an analysis dialog, completed",
  async run({ ui, outDir, src }) {
    // Scenario 02 downloads the same video with the same name: yt-dlp would find it already present and
    // would not write a new file. The videos of the previous scenarios are deleted (the E2E temporary folder).
    for (const f of listFiles(outDir).keys()) {
      if (/\.(mp4|mkv|webm)$/i.test(f)) fs.rmSync(path.join(outDir, f));
    }
    const before = listFiles(outDir);
    await ui.click("switch", "Smart Mode");
    await ui.waitFor(`${ui.find("switch", "Smart Mode")}[0].checked === true`, "Smart Mode on");
    // The button changes name: it now downloads right away.
    await ui.waitElement("button", "Download");
    expect(
      !(await ui.exists("button", "Analyze")),
      "with Smart Mode the Analyze button should not be there",
    );
    try {
      await submitUrl(ui, src.short.url, "Download");
      await waitRow(ui, /Smart · /, "the row appears", 90000);
      expect(!(await ui.exists("dialog")), "with Smart Mode no dialog must appear");
      await waitDone(ui, "Smart Mode download completed");
      // After the analysis done by the queue the row shows the title, not the link.
      const done = (await ui.rows()).find((r) => /Completed/.test(r.text));
      expect(
        done !== undefined && src.short.title.test(done.text),
        `in Smart Mode the completed row must show the title: "${done?.text.split(/\r?\n/)[0]}"`,
      );
      const files = newFiles(outDir, before).filter((f) => /\.(mp4|mkv|webm)$/i.test(f.rel));
      expect(
        files.length === 1,
        `expected 1 video file, found ${JSON.stringify(newFiles(outDir, before))}`,
      );
    } finally {
      await ui.clearRows().catch(() => {});
      await ui.click("switch", "Smart Mode");
      await ui.waitFor(`${ui.find("switch", "Smart Mode")}[0].checked === false`, "Smart Mode off");
    }
  },
};
