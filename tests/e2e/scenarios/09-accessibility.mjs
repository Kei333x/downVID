import { analyze } from "../flows.mjs";
import { expect, sleep } from "../lib.mjs";

const ACTIVE = `(() => {
  const el = document.activeElement;
  if (!el || el === document.body) return null;
  const cs = getComputedStyle(el);
  return {
    name: window.__e2e.nameOf(el),
    tag: el.tagName,
    inDialog: !!el.closest('dialog[open]'),
    focusVisible: el.matches(':focus-visible'),
    outlineStyle: cs.outlineStyle,
    outlineWidth: parseFloat(cs.outlineWidth),
    outlineColor: cs.outlineColor,
  };
})()`;

export default {
  name: "09 Accessibility: Tab order, visible focus, modal with trapped focus and Esc",
  async run({ app, ui, src }) {
    // The focus must be "real" even if the window is not in the foreground.
    await app.cdp.send("Emulation.setFocusEmulationEnabled", { enabled: true });
    await ui.click("textbox", "Link to download");

    // Expected order: the actionable elements of the top bar and the filters row, in DOM order.
    const expected = await ui.eval(`(() => {
      const header = document.querySelector('main > header');
      const filters = document.querySelector('[role="group"][aria-label="Filters"]').parentElement;
      const sel = 'a[href], button, input, select, textarea, [tabindex]';
      const all = [...header.querySelectorAll(sel), ...filters.querySelectorAll(sel)]
        .filter((e) => !e.disabled && e.tabIndex >= 0 && window.__e2e.visible(e));
      return all.map((e) => window.__e2e.nameOf(e));
    })()`);
    expect(expected[0] === "Link to download", `unexpected first element: ${expected[0]}`);
    expect(expected.length >= 7, `too few elements in the bar: ${JSON.stringify(expected)}`);

    const seen = [];
    for (let i = 0; i < expected.length; i++) {
      const a = await ui.eval(ACTIVE);
      expect(a !== null, `no element has the focus at step ${i}`);
      seen.push(a.name);
      expect(a.focusVisible, `focus is not :focus-visible on "${a.name}"`);
      expect(
        a.outlineStyle !== "none" && a.outlineWidth >= 2,
        `focus outline missing on "${a.name}": ${a.outlineStyle} ${a.outlineWidth}px`,
      );
      if (i < expected.length - 1) await ui.tab();
    }
    expect(
      JSON.stringify(seen) === JSON.stringify(expected),
      `Tab order differs from DOM order.\n  expected: ${JSON.stringify(expected)}\n  got: ${JSON.stringify(seen)}`,
    );
    // The buttons are reached in this order.
    const wanted = [
      "Smart Mode",
      "Import URL list…",
      "Subscriptions",
      "Settings",
      "All",
      "Pause all",
      "Resume all",
    ];
    let pos = -1;
    for (const w of wanted) {
      const p = seen.indexOf(w);
      expect(p > pos, `"${w}" not reached in the expected order (position ${p} after ${pos})`);
      pos = p;
    }

    // Modal dialog: focus inside, Tab/Shift+Tab wrap around, Esc closes.
    // "Soft" checks are collected and fail the scenario at the end, after everything has been tried.
    const problems = [];
    const soft = (cond, msg) => {
      if (!cond) problems.push(msg);
    };
    await ui.type("textbox", "Link to download", src.short.url);
    await ui.click("button", "Analyze");
    await ui.waitElement("dialog", null);
    let a = await ui.eval(ACTIVE);
    soft(a?.inDialog, `focus outside the dialog just opened: ${JSON.stringify(a)}`);
    await analyze(ui, src.short.url, { skipSubmit: true });
    a = await ui.eval(ACTIVE);
    soft(
      a?.inDialog,
      `at the end of the analysis the focus is no longer in the dialog: ${JSON.stringify(a)} (the Cancel button that had it is replaced by the qualities)`,
    );
    let leaked = 0;
    for (let i = 0; i < 14; i++) {
      await ui.tab();
      a = await ui.eval(ACTIVE);
      if (!a?.inDialog) leaked++;
      else soft(a.outlineStyle !== "none", `focus not visible in dialog on "${a.name}"`);
    }
    soft(leaked === 0, `the focus left the dialog ${leaked} times out of 14 Tabs`);
    leaked = 0;
    for (let i = 0; i < 14; i++) {
      await ui.tab(true);
      a = await ui.eval(ACTIVE);
      if (!a?.inDialog) leaked++;
    }
    soft(leaked === 0, `the focus left the dialog ${leaked} times out of 14 Shift+Tabs`);
    await ui.escape();
    try {
      await ui.waitFor(
        "document.querySelector('dialog[open]') === null",
        "Esc closes the dialog",
        5000,
      );
    } catch {
      problems.push("Esc does not close the dialog");
    }
    await sleep(300);
    soft(await ui.exists("button", "Settings"), "page not usable after Esc");
    expect(problems.length === 0, problems.join("; "));
  },
};
