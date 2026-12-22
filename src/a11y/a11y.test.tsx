import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { type ReactNode, useState } from "react";
import { afterEach, beforeAll, beforeEach, describe, expect, it, vi } from "vitest";
import type { Analysis_Serialize, DownloadRow_Serialize } from "@/bindings";
import { Modal } from "@/components/ui/Modal";
import { AnalyzeDialog } from "../features/analyze/AnalyzeDialog";
import { DownloadsList } from "../features/downloads/DownloadsList";
import { DownloadsPage } from "../features/downloads/DownloadsPage";
import { makeRow } from "../features/downloads/fixtures";
import { NoticeBanner } from "../features/downloads/NoticeBanner";
import { useAnalyzeTarget, useNotice, useToast } from "../features/downloads/store";
import { Toaster } from "../features/downloads/Toaster";
import { makeSettings } from "../features/settings/fixtures";
import { SettingsPage } from "../features/settings/SettingsPage";
import { makeSubscription } from "../features/subscriptions/fixtures";
import { SubscriptionsPage } from "../features/subscriptions/SubscriptionsPage";
import { seriousViolations, tabbables } from "./helpers";

const mocks = vi.hoisted(() => ({
  listDownloads: vi.fn(),
  getSettings: vi.fn(),
  setSettings: vi.fn(),
  enqueueSmart: vi.fn(),
  importUrlList: vi.fn(),
  analyzeUrl: vi.fn(),
  defaultOutputDir: vi.fn(),
  enqueue: vi.fn(),
  pickFolder: vi.fn(),
  sidecarStatus: vi.fn(),
  openLogsFolder: vi.fn(),
  listAccounts: vi.fn(),
  listSubscriptions: vi.fn(),
}));

vi.mock("@/bindings", () => ({
  commands: mocks,
  events: { sidecarUpdate: { listen: vi.fn(async () => () => {}) } },
}));

const ok = <T,>(data: T) => ({ status: "ok" as const, data });

const URL_IN = "https://example.com/watch?v=abc";

const VIDEO: Analysis_Serialize = {
  result: {
    kind: "video",
    id: "abc",
    extractor: "youtube",
    webpageUrl: URL_IN,
    pageUrl: null,
    title: "Video title",
    uploader: "Author",
    channelUrl: null,
    durationS: 80,
    thumbnail: null,
    uploadDate: null,
    isLive: false,
    formats: [],
    subtitles: [
      { lang: "it", name: "Italian", automatic: false, exts: ["vtt"] },
      { lang: "en", name: null, automatic: false, exts: ["vtt"] },
    ],
    hasChapters: false,
  },
  choices: {
    video: [
      {
        label: "1080p60",
        height: 1080,
        fps: 60,
        dynamicRange: "sdr",
        codec: "avc",
        videoFormatId: "137",
        audioFormatId: "140",
        estimatedSize: 52428800,
      },
    ],
    audio: [
      {
        label: "Opus 160 kbit/s",
        codec: "opus",
        abr: 160,
        formatId: "251",
        language: null,
        estimatedSize: 1048576,
      },
    ],
  },
};

const PLAYLIST: Analysis_Serialize = {
  result: {
    kind: "playlist",
    id: "pl",
    extractor: "youtube",
    webpageUrl: "https://example.com/playlist?list=pl",
    title: "My playlist",
    uploader: "Author",
    entryCount: 3,
    entries: [1, 2, 3].map((index) => ({
      index,
      id: `id${index}`,
      url: `https://example.com/watch?v=${index}`,
      title: `Brano ${index}`,
      durationS: 60,
      thumbnail: null,
      uploader: "Author",
    })),
  },
  choices: null,
};

const rows: DownloadRow_Serialize[] = [
  makeRow({ id: "r1", title: "First", status: "downloading", progress: 0.4, bytesTotal: 1000 }),
  makeRow({ id: "r2", title: "Second", status: "paused", progress: 0.2 }),
  makeRow({ id: "r3", title: "Third", status: "done", bytesTotal: 2000 }),
  makeRow({
    id: "r4",
    title: "Fourth",
    status: "error",
    error: { code: "network", message: "Network unavailable.", detail: "timeout" },
  }),
];

function Providers({ children }: { children: ReactNode }) {
  const [client] = useState(
    () => new QueryClient({ defaultOptions: { queries: { retry: false } } }),
  );
  return <QueryClientProvider client={client}>{children}</QueryClientProvider>;
}

const original = {
  height: Object.getOwnPropertyDescriptor(HTMLElement.prototype, "clientHeight"),
  width: Object.getOwnPropertyDescriptor(HTMLElement.prototype, "clientWidth"),
};

beforeAll(() => {
  // jsdom has no layout: the virtualizers need a fake visible window.
  Object.defineProperty(HTMLElement.prototype, "clientHeight", { configurable: true, value: 600 });
  Object.defineProperty(HTMLElement.prototype, "clientWidth", { configurable: true, value: 800 });
  Object.defineProperty(HTMLElement.prototype, "offsetHeight", { configurable: true, value: 600 });
  Object.defineProperty(HTMLElement.prototype, "offsetWidth", { configurable: true, value: 800 });
  return () => {
    for (const [key, d] of [
      ["clientHeight", original.height],
      ["clientWidth", original.width],
    ] as const) {
      if (d) Object.defineProperty(HTMLElement.prototype, key, d);
      else delete (HTMLElement.prototype as unknown as Record<string, unknown>)[key];
    }
  };
});

beforeEach(() => {
  for (const fn of Object.values(mocks)) fn.mockReset();
  mocks.listDownloads.mockResolvedValue(ok({ items: rows, nextCursor: null }));
  mocks.getSettings.mockResolvedValue(ok(makeSettings()));
  mocks.defaultOutputDir.mockResolvedValue(ok("C:\\Video"));
  mocks.enqueue.mockResolvedValue(ok([]));
  mocks.sidecarStatus.mockResolvedValue(
    ok([{ name: "yt-dlp", version: "2026.01.01", path: "C:\\bin\\yt-dlp.exe", updated: false }]),
  );
  mocks.listAccounts.mockResolvedValue(
    ok([{ domain: "youtube.com", cookieCount: 12, savedAt: 1_700_000_000 }]),
  );
  mocks.listSubscriptions.mockResolvedValue(ok([makeSubscription()]));
  useAnalyzeTarget.setState({ url: null });
  useToast.setState({ toast: null });
  useNotice.setState({ error: null });
});

afterEach(cleanup);

describe("axe: no serious or critical violations", () => {
  it("the check really detects problems (button without a name)", async () => {
    render(<button type="button" />);
    const found = await seriousViolations();
    expect(found.map((v) => v.id)).toContain("button-name");
  });

  it("Downloads with the list and a notice", async () => {
    useNotice.setState({
      error: { code: "network", message: "Something went wrong.", detail: "detail" },
    });
    render(
      <Providers>
        <DownloadsPage onOpenSettings={vi.fn()} onOpenSubscriptions={vi.fn()} />
        <NoticeBanner />
      </Providers>,
    );
    await screen.findByText("First");
    expect(await seriousViolations()).toEqual([]);
  });

  it("Downloads, empty list", async () => {
    mocks.listDownloads.mockResolvedValue(ok({ items: [], nextCursor: null }));
    render(
      <Providers>
        <DownloadsPage onOpenSettings={vi.fn()} onOpenSubscriptions={vi.fn()} />
      </Providers>,
    );
    await screen.findByText("No downloads");
    expect(await seriousViolations()).toEqual([]);
  });

  it("analysis dialog: video, audio and subtitles", async () => {
    mocks.analyzeUrl.mockResolvedValue(ok(VIDEO));
    render(
      <Providers>
        <AnalyzeDialog url={URL_IN} onClose={vi.fn()} />
      </Providers>,
    );
    await screen.findByText("Video title");
    expect(await seriousViolations()).toEqual([]);
    for (const name of ["Audio", "Subtitles"]) {
      fireEvent.click(screen.getByRole("tab", { name }));
      expect(await seriousViolations()).toEqual([]);
    }
  });

  it("analysis dialog: in progress", async () => {
    mocks.analyzeUrl.mockReturnValue(new Promise(() => {}));
    render(
      <Providers>
        <AnalyzeDialog url={URL_IN} onClose={vi.fn()} />
      </Providers>,
    );
    expect(await seriousViolations()).toEqual([]);
  });

  it("playlist dialog", async () => {
    mocks.analyzeUrl.mockResolvedValue(ok(PLAYLIST));
    render(
      <Providers>
        <AnalyzeDialog url={URL_IN} onClose={vi.fn()} />
      </Providers>,
    );
    await screen.findByText("My playlist");
    expect(await seriousViolations()).toEqual([]);
    fireEvent.click(screen.getByRole("tab", { name: "Audio" }));
    expect(await seriousViolations()).toEqual([]);
  });

  it("playlist dialog with the notice about links found in the page", async () => {
    mocks.analyzeUrl.mockResolvedValue(
      ok({ ...PLAYLIST, result: { ...PLAYLIST.result, extractor: "downvid:page" } }),
    );
    render(
      <Providers>
        <AnalyzeDialog url={URL_IN} onClose={vi.fn()} />
      </Providers>,
    );
    await screen.findByText(/Videos found on the page/);
    expect(await seriousViolations()).toEqual([]);
  });

  it("Settings with all sections", async () => {
    render(
      <Providers>
        <SettingsPage onBack={vi.fn()} />
      </Providers>,
    );
    await screen.findByLabelText("Proxy");
    await screen.findByText("2026.01.01");
    await screen.findByText("youtube.com");
    expect(await seriousViolations()).toEqual([]);
  });

  it("Settings with validation errors linked to the fields", async () => {
    mocks.setSettings.mockResolvedValue({
      status: "error",
      error: [{ field: "proxy", message: "Invalid proxy." }],
    });
    render(
      <Providers>
        <SettingsPage onBack={vi.fn()} />
      </Providers>,
    );
    await screen.findByLabelText("Proxy");
    fireEvent.click(screen.getByRole("button", { name: "Save" }));
    const proxy = await screen.findByLabelText("Proxy");
    await waitFor(() => expect(proxy.getAttribute("aria-invalid")).toBe("true"));
    const describedBy = proxy.getAttribute("aria-describedby");
    expect(describedBy).toBeTruthy();
    const description = (describedBy ?? "")
      .split(" ")
      .map((id) => document.getElementById(id)?.textContent ?? "")
      .join(" ");
    expect(description).toContain("Invalid proxy.");
    expect(await seriousViolations()).toEqual([]);
  });

  it("Subscriptions, with the add dialog", async () => {
    render(
      <Providers>
        <SubscriptionsPage onBack={vi.fn()} />
      </Providers>,
    );
    await screen.findByRole("heading", { name: "Test channel" });
    expect(await seriousViolations()).toEqual([]);
    fireEvent.click(screen.getByRole("button", { name: "Add subscription" }));
    await screen.findByRole("dialog");
    expect(await seriousViolations()).toEqual([]);
  });

  it("notices (toast)", async () => {
    render(
      <Providers>
        <Toaster onAnalyze={vi.fn()} />
      </Providers>,
    );
    act(() => useToast.getState().show({ kind: "clipboard", url: URL_IN }));
    const status = await screen.findByRole("status");
    expect(status.getAttribute("aria-live")).toBe("polite");
    expect(await seriousViolations()).toEqual([]);
  });
});

describe("keyboard: analysis tabs", () => {
  async function openAnalysis() {
    mocks.analyzeUrl.mockResolvedValue(ok(VIDEO));
    render(
      <Providers>
        <AnalyzeDialog url={URL_IN} onClose={vi.fn()} />
      </Providers>,
    );
    await screen.findByText("Video title");
  }

  it("has linked tablist, tab and tabpanel; only the active tab is in the Tab sequence", async () => {
    await openAnalysis();
    const tablist = screen.getByRole("tablist");
    const tabs = within(tablist).getAllByRole("tab");
    expect(tabs.map((t) => t.textContent)).toEqual(["Video", "Audio", "Subtitles"]);
    expect(tabs.map((t) => t.getAttribute("tabindex"))).toEqual(["0", "-1", "-1"]);
    const panel = screen.getByRole("tabpanel");
    expect(panel.getAttribute("aria-labelledby")).toBe(tabs[0]?.id);
    expect(tabs[0]?.getAttribute("aria-controls")).toBe(panel.id);
  });

  it("arrow keys move selection and focus, wrapping around; Home and End", async () => {
    await openAnalysis();
    const [video, audio, subs] = screen.getAllByRole("tab");
    if (!video || !audio || !subs) throw new Error("tabs missing");
    video.focus();

    fireEvent.keyDown(video, { key: "ArrowRight" });
    expect(document.activeElement).toBe(audio);
    expect(audio.getAttribute("aria-selected")).toBe("true");
    expect(screen.getByRole("tabpanel").getAttribute("aria-labelledby")).toBe(audio.id);

    fireEvent.keyDown(audio, { key: "ArrowRight" });
    expect(document.activeElement).toBe(subs);
    fireEvent.keyDown(subs, { key: "ArrowRight" });
    expect(document.activeElement).toBe(video);
    fireEvent.keyDown(video, { key: "ArrowLeft" });
    expect(document.activeElement).toBe(subs);
    fireEvent.keyDown(subs, { key: "Home" });
    expect(document.activeElement).toBe(video);
    fireEvent.keyDown(video, { key: "End" });
    expect(document.activeElement).toBe(subs);
    expect(subs.getAttribute("aria-selected")).toBe("true");
    expect(video.getAttribute("aria-selected")).toBe("false");
  });

  it("Tab from the active tab goes to the content, not to the other tabs", async () => {
    await openAnalysis();
    const [video] = screen.getAllByRole("tab");
    video?.focus();
    await userEvent.tab();
    const next = document.activeElement;
    expect(next?.getAttribute("role")).not.toBe("tab");
    expect(screen.getByRole("tabpanel").contains(next)).toBe(true);
  });
});

describe("keyboard: Downloads list", () => {
  function renderList(onAction = vi.fn(), onSelect = vi.fn(), selectedId: string | null = null) {
    const view = render(
      <DownloadsList
        rows={rows}
        selectedId={selectedId}
        hasMore={false}
        onLoadMore={vi.fn()}
        onSelect={onSelect}
        onAction={onAction}
      />,
    );
    return { ...view, onAction, onSelect };
  }

  it("is reachable with Tab, rows expose position and total, actions are in the sequence", () => {
    renderList();
    const list = screen.getByRole("list", { name: "Downloads" });
    expect(tabbables()[0]).toBe(list);
    const items = within(list).getAllByRole("listitem");
    expect(items.map((i) => i.getAttribute("aria-posinset"))).toEqual(["1", "2", "3", "4"]);
    expect(items.every((i) => i.getAttribute("aria-setsize") === "4")).toBe(true);
    // Each row's actions are buttons reachable with Tab.
    const first = items[0];
    if (!first) throw new Error("rows missing");
    expect(within(first).getAllByRole("button").length).toBeGreaterThan(0);
    expect(tabbables().filter((el) => first.contains(el))).toHaveLength(
      within(first).getAllByRole("button").length,
    );
  });

  it("up/down arrows move the selection and announce it", () => {
    const onSelect = vi.fn();
    const { rerender } = renderList(vi.fn(), onSelect, null);
    const list = screen.getByRole("list", { name: "Downloads" });
    list.focus();
    fireEvent.keyDown(list, { key: "ArrowDown" });
    expect(onSelect).toHaveBeenLastCalledWith("r1");

    rerender(
      <DownloadsList
        rows={rows}
        selectedId="r2"
        hasMore={false}
        onLoadMore={vi.fn()}
        onSelect={onSelect}
        onAction={vi.fn()}
      />,
    );
    expect(screen.getByRole("status").textContent).toBe("Selected: Second, 2 of 4");
    fireEvent.keyDown(list, { key: "ArrowUp" });
    expect(onSelect).toHaveBeenLastCalledWith("r1");
    fireEvent.keyDown(list, { key: "ArrowDown" });
    expect(onSelect).toHaveBeenLastCalledWith("r3");
  });

  it("Space pauses or resumes, Delete removes the selected row", () => {
    const { onAction, rerender } = renderList(vi.fn(), vi.fn(), "r1");
    const list = screen.getByRole("list", { name: "Downloads" });
    fireEvent.keyDown(list, { key: " " });
    expect(onAction).toHaveBeenLastCalledWith("pause", rows[0]);
    fireEvent.keyDown(list, { key: "Delete" });
    expect(onAction).toHaveBeenLastCalledWith("remove", rows[0]);

    rerender(
      <DownloadsList
        rows={rows}
        selectedId="r2"
        hasMore={false}
        onLoadMore={vi.fn()}
        onSelect={vi.fn()}
        onAction={onAction}
      />,
    );
    fireEvent.keyDown(list, { key: " " });
    expect(onAction).toHaveBeenLastCalledWith("resume", rows[1]);
  });

  it("the progress bar has role and values", () => {
    renderList();
    const bar = screen.getAllByRole("progressbar")[0];
    expect(bar?.getAttribute("aria-valuenow")).toBe("40");
    expect(bar?.getAttribute("aria-valuemin")).toBe("0");
    expect(bar?.getAttribute("aria-valuemax")).toBe("100");
    expect(bar?.getAttribute("aria-label")).toContain("First");
  });
});

describe("keyboard: modal dialogs", () => {
  function Harness() {
    const [open, setOpen] = useState(false);
    return (
      <>
        <button type="button" onClick={() => setOpen(true)}>
          Open
        </button>
        <button type="button">Outside</button>
        {open ? (
          <Modal title="Test" onClose={() => setOpen(false)}>
            <input aria-label="Name" />
            <button type="button" onClick={() => setOpen(false)}>
              Close
            </button>
          </Modal>
        ) : null}
      </>
    );
  }

  it("traps the focus, closes with Esc and returns it to the originating element", async () => {
    render(<Harness />);
    const opener = screen.getByRole("button", { name: "Open" });
    opener.focus();
    fireEvent.click(opener);

    const dialog = screen.getByRole("dialog", { name: "Test" });
    const input = within(dialog).getByLabelText("Name");
    const close = within(dialog).getByRole("button", { name: "Close" });
    expect(dialog.contains(document.activeElement)).toBe(true);
    expect(document.activeElement).toBe(input);

    // Forward: input -> Close -> (wrap) input; never outside the dialog.
    await userEvent.tab();
    expect(document.activeElement).toBe(close);
    await userEvent.tab();
    expect(document.activeElement).toBe(input);
    // Backward from the first: jumps to the last.
    await userEvent.tab({ shift: true });
    expect(document.activeElement).toBe(close);

    fireEvent.keyDown(close, { key: "Escape" });
    expect(screen.queryByRole("dialog")).toBeNull();
    expect(document.activeElement).toBe(opener);
  });

  it("closing with the button also returns the focus", () => {
    render(<Harness />);
    const opener = screen.getByRole("button", { name: "Open" });
    opener.focus();
    fireEvent.click(opener);
    fireEvent.click(screen.getByRole("button", { name: "Close" }));
    expect(document.activeElement).toBe(opener);
  });

  it("the closed analysis dialog returns the focus to whoever opened it", async () => {
    mocks.analyzeUrl.mockResolvedValue(ok(VIDEO));
    function Opener() {
      const [open, setOpen] = useState(false);
      return (
        <Providers>
          <button type="button" onClick={() => setOpen(true)}>
            Analyze here
          </button>
          {open ? <AnalyzeDialog url={URL_IN} onClose={() => setOpen(false)} /> : null}
        </Providers>
      );
    }
    render(<Opener />);
    const opener = screen.getByRole("button", { name: "Analyze here" });
    opener.focus();
    fireEvent.click(opener);
    await screen.findByText("Video title");
    const dialog = screen.getByRole("dialog");
    // The "Cancel" button of the analysis in progress, which had the focus, was replaced by the
    // qualities: the focus must stay in the dialog (bug found by the real-UI E2E).
    await waitFor(() => expect(dialog.contains(document.activeElement)).toBe(true));
    // No matter how many Tabs are pressed, the focus stays in the dialog.
    for (let i = 0; i < 15; i++) {
      await userEvent.tab();
      expect(dialog.contains(document.activeElement)).toBe(true);
    }
    fireEvent.keyDown(dialog, { key: "Escape" });
    expect(document.activeElement).toBe(opener);
  });
});
