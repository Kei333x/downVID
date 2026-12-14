import { analyze, closeSettings, openSettings, saveSettings, waitRow } from "../flows.mjs";
import { expect, sleep } from "../lib.mjs";

const progress = (ui) =>
  ui.eval(
    `Number(document.querySelector('[role=listitem] [role=progressbar]')?.getAttribute('aria-valuenow') ?? -1)`,
  );

export default {
  name: "03 Pause and resume on a long download with a speed limit",
  async run({ ui, src }) {
    // Speed limit from Settings, to have time to act.
    await openSettings(ui);
    await ui.type("spinbutton", { re: "^Speed limit" }, "400");
    await saveSettings(ui);
    await closeSettings(ui);

    try {
      await analyze(ui, src.long.url);
      await ui.click("radio", { re: src.long.quality.source }, { scope: "dialog[open]" });
      await ui.click("button", "Download", { scope: "dialog[open]" });
      await ui.waitFor("document.querySelector('dialog[open]') === null", "dialog closed");
      await waitRow(ui, src.long.title, "the row appears", 60000);
      await ui.waitFor(
        `${ui.find("listitem")}.some((e) => /\\bDownloading\\b/.test(e.innerText))`,
        "Downloading status",
        60000,
      );
      // Waits for visible progress before pausing.
      await ui.waitFor(
        `Number(document.querySelector('[role=listitem] [role=progressbar]')?.getAttribute('aria-valuenow') ?? 0) >= 1`,
        "progress >= 1%",
        90000,
        300,
      );

      await ui.click("button", { re: "^Pause: " });
      await ui.waitFor(
        `${ui.find("listitem")}.some((e) => /Paused/.test(e.innerText))`,
        "Paused status",
        30000,
      );
      const atPause = await progress(ui);
      expect(atPause >= 1, `progress at pause: ${atPause}`);
      expect(await ui.exists("button", { re: "^Resume: " }), "Resume button missing");
      await sleep(4000);
      const stillPaused = await progress(ui);
      const stateText = (await ui.rows())[0].text;
      expect(/Paused/.test(stateText), `the row did not stay paused: ${stateText}`);
      expect(
        stillPaused === atPause,
        `progress changed while paused: ${atPause} -> ${stillPaused}`,
      );

      await ui.click("button", { re: "^Resume: " });
      await ui.waitFor(
        `${ui.find("listitem")}.some((e) => /\\bDownloading\\b/.test(e.innerText) && !/Paused/.test(e.innerText))`,
        "Downloading status after resume",
        60000,
      );
      await ui.waitFor(
        `Number(document.querySelector('[role=listitem] [role=progressbar]')?.getAttribute('aria-valuenow') ?? 0) > ${atPause}`,
        `progress beyond ${atPause}% after resume`,
        120000,
        500,
      );

      // Cancel: the download is long, there is no need to finish it.
      await ui.click("button", { re: "^Cancel: " });
      await ui.waitFor(
        `${ui.find("listitem")}.some((e) => /Canceled/.test(e.innerText))`,
        "Canceled status",
        30000,
      );
    } finally {
      await ui.clearRows().catch(() => {});
      // Removes the speed limit for the following scenarios.
      if (!(await ui.exists("button", { re: "^Back to downloads$" }))) {
        await openSettings(ui);
      }
      await ui.type("spinbutton", { re: "^Speed limit" }, "");
      await saveSettings(ui);
      await closeSettings(ui);
    }
  },
};
