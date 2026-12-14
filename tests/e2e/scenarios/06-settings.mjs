import { closeSettings, openSettings, saveSettings } from "../flows.mjs";
import { expect } from "../lib.mjs";

// Deliberately switches to Italian (the other bundled language) and back: the Italian
// accessible names below are the Italian UI texts from src/i18n/it.ts.
export default {
  name: "06 Settings: concurrent downloads and language, persistence after restart",
  async run({ app, ui }) {
    await openSettings(ui);
    await ui.type("spinbutton", { re: "^Concurrent downloads" }, "5");
    await ui.choose({ re: "^Language$" }, "it");
    await ui.click("button", "Salva");
    // The UI switches to Italian.
    await ui.waitFor(
      `document.body.innerText.includes("Impostazioni salvate.")`,
      "Italian text after saving",
    );
    const t = await ui.text();
    expect(
      t.includes("Torna ai download") && t.includes("Download contemporanei"),
      "UI not in Italian",
    );
    await ui.click("button", "Torna ai download");
    await ui.waitElement("textbox", "Link da scaricare");
    expect(
      (await ui.text()).includes("Nessun download") ||
        (await ui.exists("button", "Metti tutto in pausa")),
      "the Downloads page is not in Italian",
    );

    await app.restart();
    await ui.waitElement("button", "Impostazioni");
    expect(
      await ui.exists("button", "Metti tutto in pausa"),
      "after the restart the UI is not in Italian",
    );
    await ui.click("button", "Impostazioni");
    await ui.waitElement("spinbutton", { re: "^Download contemporanei" });
    const max = await ui.eval(
      `${ui.find("spinbutton", { re: "^Download contemporanei" })}[0].value`,
    );
    expect(max === "5", `concurrent downloads after the restart: ${max}, expected 5`);
    const lang = await ui.eval(`${ui.find("combobox", { re: "^Lingua$" })}[0].value`);
    expect(lang === "it", `language after the restart: ${lang}, expected it`);

    // Restore the baseline values for the following scenarios.
    await ui.type("spinbutton", { re: "^Download contemporanei" }, "3");
    await ui.choose({ re: "^Lingua$" }, "en");
    await saveSettings(ui);
    await ui.waitFor(`document.body.innerText.includes("Settings saved.")`, "UI back in English");
    await closeSettings(ui);
  },
};
