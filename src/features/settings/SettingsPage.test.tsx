import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { createQueryClient } from "@/app/queryClient";
import type { Settings_Serialize } from "@/bindings";
import { setLanguage } from "@/i18n";
import { useSmartMode } from "./api";
import { useApplyAppearance } from "./appearance";
import { makeSettings } from "./fixtures";
import { SettingsPage } from "./SettingsPage";

const mocks = vi.hoisted(() => ({
  getSettings: vi.fn(),
  setSettings: vi.fn(),
  pickFolder: vi.fn(),
  sidecarStatus: vi.fn(),
  openLogsFolder: vi.fn(),
}));

vi.mock("@/bindings", () => ({
  commands: mocks,
  events: { sidecarUpdate: { listen: vi.fn(async () => () => {}) } },
}));

function Harness() {
  useApplyAppearance();
  return <SettingsPage onBack={vi.fn()} />;
}

function renderPage(settings: Settings_Serialize = makeSettings()) {
  mocks.getSettings.mockResolvedValue({ status: "ok", data: settings });
  const client = new QueryClient({ defaultOptions: { queries: { retry: false } } });
  return render(
    <QueryClientProvider client={client}>
      <Harness />
    </QueryClientProvider>,
  );
}

/** Backend echo: returns what it receives (with the optional fields filled in). */
function echoSave() {
  mocks.setSettings.mockImplementation(async (s: Settings_Serialize) => ({
    status: "ok",
    data: { ...makeSettings(), ...s },
  }));
}

beforeEach(() => {
  for (const fn of Object.values(mocks)) fn.mockReset();
});

afterEach(async () => {
  cleanup();
  document.documentElement.classList.remove("dark");
  await setLanguage("en");
});

describe("SettingsPage", () => {
  it("loads the settings and shows them in the form", async () => {
    renderPage(makeSettings({ maxConcurrent: 5, proxy: "http://p:8080", rateLimitKib: 500 }));
    const concurrent = await screen.findByLabelText("Concurrent downloads (1–10)");
    expect((concurrent as HTMLInputElement).value).toBe("5");
    expect((screen.getByLabelText("Proxy") as HTMLInputElement).value).toBe("http://p:8080");
    expect(
      (screen.getByLabelText("Speed limit (KiB/s, empty = none)") as HTMLInputElement).value,
    ).toBe("500");
    expect(screen.getByRole("heading", { name: "Default quality (Smart Mode)" })).toBeTruthy();
  });

  it("saves the changes and shows the confirmation", async () => {
    echoSave();
    renderPage();
    const concurrent = await screen.findByLabelText("Concurrent downloads (1–10)");
    fireEvent.change(concurrent, { target: { value: "7" } });
    fireEvent.change(screen.getByLabelText("Speed limit (KiB/s, empty = none)"), {
      target: { value: "250" },
    });
    fireEvent.change(screen.getByLabelText("Subtitle languages (comma separated)"), {
      target: { value: "it, en" },
    });
    fireEvent.click(screen.getByRole("button", { name: "Save" }));

    await screen.findByText("Settings saved.");
    expect(mocks.setSettings).toHaveBeenCalledTimes(1);
    const sent = mocks.setSettings.mock.calls[0]?.[0];
    expect(sent).toMatchObject({
      maxConcurrent: 7,
      rateLimitKib: 250,
      outputDir: null,
      smartSubtitles: { languages: ["it", "en"], automatic: false, mode: "file" },
    });
  });

  it("saves the automatic update and the yt-dlp channel", async () => {
    echoSave();
    renderPage();
    const auto = await screen.findByLabelText("Update yt-dlp automatically");
    expect((auto as HTMLInputElement).checked).toBe(true);
    fireEvent.click(auto);
    fireEvent.change(screen.getByLabelText("yt-dlp channel"), { target: { value: "nightly" } });
    expect(screen.getByText("Nightly gets fixes sooner but is less tested.")).toBeTruthy();
    fireEvent.click(screen.getByRole("button", { name: "Save" }));

    await screen.findByText("Settings saved.");
    expect(mocks.setSettings.mock.calls[0]?.[0]).toMatchObject({
      autoUpdateYtdlp: false,
      ytdlpChannel: "nightly",
    });
  });

  it("shows the setSettings errors next to the right field", async () => {
    mocks.setSettings.mockResolvedValue({
      status: "error",
      error: [
        { field: "maxConcurrent", message: "From 1 to 10 downloads." },
        { field: "proxy", message: "Invalid proxy address." },
      ],
    });
    renderPage();
    await screen.findByLabelText("Proxy");
    fireEvent.click(screen.getByRole("button", { name: "Save" }));

    const proxy = screen.getByLabelText("Proxy");
    await waitFor(() => expect(proxy.getAttribute("aria-invalid")).toBe("true"));
    // The field is described by its hint and by the error.
    const proxyTexts = (proxy.getAttribute("aria-describedby") ?? "")
      .split(" ")
      .map((id) => document.getElementById(id)?.textContent);
    expect(proxyTexts).toHaveLength(2);
    expect(proxyTexts).toContain("Invalid proxy address.");

    const concurrent = screen.getByLabelText("Concurrent downloads (1–10)");
    const concurrentAlert = document.getElementById(
      concurrent.getAttribute("aria-describedby") ?? "",
    );
    expect(concurrentAlert?.textContent).toBe("From 1 to 10 downloads.");
    // The other field has no errors.
    expect(screen.getByLabelText("Download folder").getAttribute("aria-invalid")).toBe("false");
  });

  it("errors on unknown fields appear at the top", async () => {
    mocks.setSettings.mockResolvedValue({
      status: "error",
      error: [{ field: "somethingNew", message: "Value not accepted." }],
    });
    renderPage();
    await screen.findByLabelText("Proxy");
    fireEvent.click(screen.getByRole("button", { name: "Save" }));
    expect((await screen.findByText("Value not accepted.")).closest("[role=alert]")).toBeTruthy();
  });

  it("Browse… sets the chosen folder and ignores cancellation", async () => {
    mocks.pickFolder.mockResolvedValueOnce({ status: "ok", data: "D:\\Video" });
    renderPage();
    const input = (await screen.findByLabelText("Download folder")) as HTMLInputElement;
    fireEvent.click(screen.getByRole("button", { name: "Browse…" }));
    await waitFor(() => expect(input.value).toBe("D:\\Video"));

    mocks.pickFolder.mockResolvedValueOnce({ status: "ok", data: null });
    fireEvent.click(screen.getByRole("button", { name: "Browse…" }));
    await waitFor(() => expect(mocks.pickFolder).toHaveBeenCalledTimes(2));
    expect(input.value).toBe("D:\\Video");
  });

  it("Discard changes restores the saved values", async () => {
    renderPage();
    const proxy = (await screen.findByLabelText("Proxy")) as HTMLInputElement;
    fireEvent.change(proxy, { target: { value: "http://x:1" } });
    expect(proxy.value).toBe("http://x:1");
    fireEvent.click(screen.getByRole("button", { name: "Discard changes" }));
    expect(proxy.value).toBe("");
  });

  it("switching to audio offers the audio formats and saves them", async () => {
    echoSave();
    renderPage();
    const kind = await screen.findByLabelText("Type");
    fireEvent.change(kind, { target: { value: "audio" } });
    fireEvent.change(screen.getByLabelText("Audio format"), { target: { value: "flac" } });
    fireEvent.click(screen.getByRole("button", { name: "Save" }));
    await screen.findByText("Settings saved.");
    expect(mocks.setSettings.mock.calls[0]?.[0]).toMatchObject({
      smartRequest: { mode: "audio", container: "flac", bitrateK: null },
    });
  });

  it("the chosen language shows immediately, saving confirms it", async () => {
    echoSave();
    renderPage();
    const language = await screen.findByLabelText("Language");
    expect(screen.getByRole("heading", { name: "Settings" })).toBeTruthy();
    fireEvent.change(language, { target: { value: "it" } });

    // Preview: the interface is already in Italian, without having saved.
    await screen.findByRole("heading", { name: "Impostazioni" });
    expect(mocks.setSettings).not.toHaveBeenCalled();
    expect(document.documentElement.lang).toBe("it");

    fireEvent.click(screen.getByRole("button", { name: "Salva" }));
    await screen.findByText("Impostazioni salvate.");
    expect(screen.getByRole("button", { name: "Torna ai download" })).toBeTruthy();
    expect(screen.queryByRole("heading", { name: "Settings" })).toBeNull();
    expect(document.documentElement.lang).toBe("it");
  });

  it("Discard changes restores the saved language", async () => {
    renderPage();
    fireEvent.change(await screen.findByLabelText("Language"), { target: { value: "it" } });
    await screen.findByRole("heading", { name: "Impostazioni" });
    fireEvent.click(screen.getByRole("button", { name: "Annulla modifiche" }));
    await screen.findByRole("heading", { name: "Settings" });
    expect(document.documentElement.lang).toBe("en");
    expect(mocks.setSettings).not.toHaveBeenCalled();
  });

  it("the chosen theme shows immediately, Discard changes restores the saved one", async () => {
    renderPage();
    const theme = await screen.findByLabelText("Theme");
    expect(document.documentElement.classList.contains("dark")).toBe(false);
    fireEvent.change(theme, { target: { value: "dark" } });
    expect(document.documentElement.classList.contains("dark")).toBe(true);
    fireEvent.click(screen.getByRole("button", { name: "Discard changes" }));
    expect(document.documentElement.classList.contains("dark")).toBe(false);
  });

  it("leaving without saving restores the saved theme and language", async () => {
    const view = renderPage();
    fireEvent.change(await screen.findByLabelText("Theme"), { target: { value: "dark" } });
    fireEvent.change(screen.getByLabelText("Language"), { target: { value: "it" } });
    expect(document.documentElement.classList.contains("dark")).toBe(true);
    view.unmount();
    expect(document.documentElement.classList.contains("dark")).toBe(false);
    await waitFor(() => expect(document.documentElement.lang).toBe("en"));
  });

  it("after saving the dark theme stays applied", async () => {
    echoSave();
    renderPage();
    const theme = await screen.findByLabelText("Theme");
    fireEvent.change(theme, { target: { value: "dark" } });
    fireEvent.click(screen.getByRole("button", { name: "Save" }));
    await screen.findByText("Settings saved.");
    expect(document.documentElement.classList.contains("dark")).toBe(true);

    fireEvent.change(within(document.body).getByLabelText("Theme"), { target: { value: "light" } });
    fireEvent.click(screen.getByRole("button", { name: "Save" }));
    await waitFor(() => expect(document.documentElement.classList.contains("dark")).toBe(false));
  });
});

describe("SettingsPage: saving does not overwrite newer values", () => {
  const delayedEcho = () =>
    mocks.setSettings.mockImplementation(async (s: Settings_Serialize) => {
      await new Promise((r) => setTimeout(r, 50));
      return { status: "ok", data: { ...makeSettings(), ...s } };
    });

  it("keeps what was typed while the save was running", async () => {
    delayedEcho();
    renderPage();
    const proxy = (await screen.findByLabelText("Proxy")) as HTMLInputElement;
    fireEvent.change(screen.getByLabelText("Concurrent downloads (1–10)"), {
      target: { value: "07" },
    });
    fireEvent.click(screen.getByRole("button", { name: "Save" }));
    await screen.findByRole("button", { name: "Saving…" });
    fireEvent.change(proxy, { target: { value: "http://typed:1" } });
    await screen.findByRole("button", { name: "Save" });
    expect(proxy.value).toBe("http://typed:1");
    expect(screen.queryByText("Settings saved.")).toBeNull();
    // Fields left alone take the normalized value returned by the backend.
    expect((screen.getByLabelText("Concurrent downloads (1–10)") as HTMLInputElement).value).toBe(
      "7",
    );
  });

  it("does not revert a Smart Mode toggle still being saved", async () => {
    delayedEcho();
    mocks.getSettings.mockResolvedValue({ status: "ok", data: makeSettings() });
    function Both() {
      const smart = useSmartMode();
      return (
        <>
          <button type="button" onClick={smart.toggle} disabled={!smart.loaded}>
            toggle
          </button>
          <SettingsPage onBack={vi.fn()} />
        </>
      );
    }
    render(
      <QueryClientProvider client={createQueryClient()}>
        <Both />
      </QueryClientProvider>,
    );
    const save = await screen.findByRole("button", { name: "Save" });
    fireEvent.click(screen.getByRole("button", { name: "toggle" }));
    fireEvent.click(save);
    await screen.findByText("Settings saved.");
    expect(mocks.setSettings.mock.calls.map((c) => c[0].smartMode)).toEqual([true, true]);
  });
});
