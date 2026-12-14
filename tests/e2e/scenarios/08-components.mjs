import { closeSettings, openSettings } from "../flows.mjs";
import { expect } from "../lib.mjs";

export default {
  name: "08 Components: the table shows the versions of yt-dlp, ffmpeg, ffprobe, deno",
  async run({ ui }) {
    await openSettings(ui);
    await ui.waitFor(
      `document.querySelector('table') && document.querySelectorAll('table tbody tr').length >= 4`,
      "components table",
      30000,
    );
    const rows = await ui.eval(
      `[...document.querySelectorAll('table tbody tr')].map((tr) => [tr.querySelector('th').innerText.trim(), tr.querySelector('td span').innerText.trim()])`,
    );
    const byName = Object.fromEntries(rows);
    for (const name of ["yt-dlp", "ffmpeg", "ffprobe", "deno"]) {
      expect(name in byName, `missing component: ${name} (found ${JSON.stringify(rows)})`);
      expect(
        /\d/.test(byName[name]) && byName[name] !== "not found",
        `invalid version of ${name}: "${byName[name]}"`,
      );
    }
    await closeSettings(ui);
  },
};
