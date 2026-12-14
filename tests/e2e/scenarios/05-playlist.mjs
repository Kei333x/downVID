import path from "node:path";
import { analyze, waitRows } from "../flows.mjs";
import { expect, listFiles, newFiles } from "../lib.mjs";

export default {
  name: "05 Playlist: 2 items, rows with title · i/n, files in the subfolder",
  async run({ ui, outDir, src }) {
    const before = listFiles(outDir);
    await analyze(ui, src.playlist.url);
    const head = await ui.eval(`document.querySelector('dialog[open]').innerText`);
    expect(/items?/.test(head), "the item count is missing");
    const playlistTitle = (
      await ui.eval(`document.querySelector('dialog[open] p.font-medium').innerText`)
    ).trim();
    expect(playlistTitle.length > 0, "playlist title is empty");

    // The dialog starts with all items selected: "None" deselects them and the button gets disabled.
    await ui.click("button", "None", { scope: "dialog[open]" });
    await ui.waitFor(
      `document.querySelector('dialog[open]').innerText.includes("0 selected")`,
      "counter 0 selected",
    );
    expect(
      await ui.eval(
        `${ui.find("button", { re: "^Download \\d+ item" }, "dialog[open]")}[0].disabled`,
      ),
      "the Download button should be disabled with no selection",
    );
    if (src.playlist.audio) {
      await ui.click("tab", "Audio", { scope: "dialog[open]" });
    }

    await ui.click("checkbox", { re: "^1\\. " }, { scope: "dialog[open]" });
    await ui.click("checkbox", { re: "^2\\. " }, { scope: "dialog[open]" });
    await ui.waitFor(
      `document.querySelector('dialog[open]').innerText.includes("2 selected")`,
      "counter 2 selected",
    );
    // Low quality so as not to download too much.
    await ui.click("button", "Download 2 items", { scope: "dialog[open]" });
    await ui.waitFor("document.querySelector('dialog[open]') === null", "dialog closed");

    const pattern = /·\s*\d+\/\d+/;
    const rows = await waitRows(ui, pattern, 2, "two playlist rows");
    expect(rows.length === 2, `expected 2 playlist rows, found ${rows.length}`);
    for (const r of rows) {
      expect(
        r.text.includes(playlistTitle),
        `row without playlist title "${playlistTitle}": ${r.text}`,
      );
    }
    // Waits for both to complete.
    await waitRows(ui, /Completed/, 2, "two downloads completed", 300000);

    const files = newFiles(outDir, before).filter((f) =>
      /\.(mp4|mkv|webm|m4a|mp3|opus|flac|ogg)$/i.test(f.rel),
    );
    expect(
      files.length === 2,
      `expected 2 files, found ${JSON.stringify(newFiles(outDir, before))}`,
    );
    for (const f of files) {
      expect(path.dirname(f.rel) !== ".", `file not in a subfolder: ${f.rel}`);
    }
    expect(
      new Set(files.map((f) => path.dirname(f.rel))).size === 1,
      "the two files should be in the same subfolder",
    );
    await ui.clearRows();
  },
};
