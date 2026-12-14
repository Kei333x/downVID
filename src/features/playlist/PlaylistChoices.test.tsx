import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { PlaylistEntry_Serialize } from "@/bindings";
import { PlaylistChoices } from "./PlaylistChoices";
import { PAGE_LINKS_EXTRACTOR } from "./pageLinks";
import type { PlaylistResult } from "./types";

const mocks = vi.hoisted(() => ({
  defaultOutputDir: vi.fn(),
  enqueue: vi.fn(),
}));

vi.mock("@/bindings", () => ({ commands: mocks, events: {} }));

function makePlaylist(n: number, entryCount: number | null = n): PlaylistResult {
  const entries: PlaylistEntry_Serialize[] = Array.from({ length: n }, (_, i) => ({
    index: i + 1,
    id: `id${i + 1}`,
    url: `https://example.com/watch?v=${i + 1}`,
    title: i === 1 ? null : `Brano ${i + 1}${i % 2 === 0 ? " live" : ""}`,
    durationS: 60 + i,
    thumbnail: null,
    uploader: "Author",
  }));
  return {
    kind: "playlist",
    id: "pl",
    extractor: "youtube",
    webpageUrl: "https://example.com/playlist?list=pl",
    title: "My playlist",
    uploader: "Author",
    entryCount,
    entries,
  };
}

function renderChoices(playlist: PlaylistResult, onClose = vi.fn()) {
  const client = new QueryClient({ defaultOptions: { queries: { retry: false } } });
  render(
    <QueryClientProvider client={client}>
      <PlaylistChoices playlist={playlist} onClose={onClose} />
    </QueryClientProvider>,
  );
  return onClose;
}

function enqueued(): Array<Record<string, unknown>> {
  const [downloads] = mocks.enqueue.mock.calls[0] ?? [];
  return downloads;
}

const originalClientHeight = Object.getOwnPropertyDescriptor(HTMLElement.prototype, "clientHeight");
const originalWidth = Object.getOwnPropertyDescriptor(HTMLElement.prototype, "clientWidth");

beforeEach(() => {
  // jsdom has no layout: the virtualizer needs a fake visible window.
  Object.defineProperty(HTMLElement.prototype, "clientHeight", { configurable: true, value: 256 });
  Object.defineProperty(HTMLElement.prototype, "clientWidth", { configurable: true, value: 600 });
  mocks.defaultOutputDir
    .mockReset()
    .mockResolvedValue({ status: "ok", data: "C:\\Video\\downVID" });
  mocks.enqueue.mockReset().mockResolvedValue({ status: "ok", data: [] });
});
afterEach(() => {
  cleanup();
  if (originalClientHeight)
    Object.defineProperty(HTMLElement.prototype, "clientHeight", originalClientHeight);
  if (originalWidth) Object.defineProperty(HTMLElement.prototype, "clientWidth", originalWidth);
});

describe("PlaylistChoices", () => {
  it("shows title, author and number of items", () => {
    renderChoices(makePlaylist(5));
    expect(screen.getByText("My playlist")).toBeTruthy();
    expect(screen.getByText(/Author · 5 items/)).toBeTruthy();
    expect(screen.getByText("5 selected")).toBeTruthy();
  });

  it("with 5000 items it does not create 5000 rows in the DOM", () => {
    renderChoices(makePlaylist(5000));
    const rows = screen.getAllByRole("checkbox", { name: /^\d+\. / });
    expect(rows.length).toBeGreaterThan(0);
    expect(rows.length).toBeLessThan(60);
    expect(screen.getByText("5000 selected")).toBeTruthy();
  });

  it("None and Select all act on the filtered items", () => {
    renderChoices(makePlaylist(10));
    fireEvent.click(screen.getByRole("button", { name: "None" }));
    expect(screen.getByText("0 selected")).toBeTruthy();
    expect((screen.getByRole("button", { name: /^Download/ }) as HTMLButtonElement).disabled).toBe(
      true,
    );

    // "live" appears in the titles with odd index (1,3,5,7,9): 5 items.
    fireEvent.change(screen.getByLabelText("Filter by title"), { target: { value: "LIVE" } });
    fireEvent.click(screen.getByRole("button", { name: "Select all" }));
    expect(screen.getByText("5 selected")).toBeTruthy();

    fireEvent.change(screen.getByLabelText("Filter by title"), { target: { value: "" } });
    fireEvent.click(screen.getByRole("button", { name: "Select all" }));
    expect(screen.getByText("10 selected")).toBeTruthy();

    fireEvent.change(screen.getByLabelText("Filter by title"), { target: { value: "live" } });
    fireEvent.click(screen.getByRole("button", { name: "None" }));
    expect(screen.getByText("5 selected")).toBeTruthy();
  });

  it("the range selects only those items", async () => {
    renderChoices(makePlaylist(10));
    fireEvent.change(screen.getByLabelText("From #"), { target: { value: "3" } });
    fireEvent.change(screen.getByLabelText("to #"), { target: { value: "5" } });
    fireEvent.click(screen.getByRole("button", { name: "Select range" }));
    expect(screen.getByText("3 selected")).toBeTruthy();

    fireEvent.click(screen.getByRole("button", { name: "Download 3 items" }));
    await waitFor(() => expect(mocks.enqueue).toHaveBeenCalledTimes(1));
    expect(enqueued().map((d) => (d.playlist as { index: number }).index)).toEqual([3, 4, 5]);
  });

  it("a single enqueue call with N items and the correct PlaylistRefs", async () => {
    const onClose = renderChoices(makePlaylist(4, 40));
    fireEvent.click(screen.getByRole("checkbox", { name: /^1\. / }));
    fireEvent.change(screen.getByLabelText("Maximum quality"), { target: { value: "720" } });
    fireEvent.change(screen.getByLabelText("Container"), { target: { value: "mkv" } });
    fireEvent.click(screen.getByRole("button", { name: "Download 3 items" }));

    await waitFor(() => expect(mocks.enqueue).toHaveBeenCalledTimes(1));
    expect(enqueued()).toEqual([
      {
        url: "https://example.com/watch?v=2",
        extractor: null,
        mediaId: null,
        title: null,
        uploader: "Author",
        durationS: 61,
        thumbnailUrl: null,
        request: {
          mode: "video",
          maxHeight: 720,
          maxFps: null,
          codec: "any",
          hdr: false,
          container: "mkv",
        },
        qualityLabel: "720p",
        outputDir: "C:\\Video\\downVID",
        priority: 0,
        subtitles: null,
        playlist: { title: "My playlist", index: 2, count: 40 },
      },
      expect.objectContaining({ playlist: { title: "My playlist", index: 3, count: 40 } }),
      expect.objectContaining({ playlist: { title: "My playlist", index: 4, count: 40 } }),
    ]);
    await waitFor(() => expect(onClose).toHaveBeenCalled());
  });

  it("audio and subtitles for the playlist", async () => {
    renderChoices(makePlaylist(2));
    fireEvent.click(screen.getByRole("tab", { name: "Audio" }));
    fireEvent.change(screen.getByLabelText("Audio format"), { target: { value: "flac" } });
    fireEvent.change(screen.getByLabelText("Subtitle languages"), {
      target: { value: "it, en" },
    });
    fireEvent.click(screen.getByLabelText("Also automatic"));
    expect(
      (screen.getByRole("option", { name: "Embedded in the video" }) as HTMLOptionElement).disabled,
    ).toBe(true);
    fireEvent.click(screen.getByRole("button", { name: "Download 2 items" }));

    await waitFor(() => expect(mocks.enqueue).toHaveBeenCalledTimes(1));
    const first = enqueued()[0];
    expect(first?.request).toEqual({ mode: "audio", container: "flac", bitrateK: null });
    expect(first?.qualityLabel).toBe("FLAC");
    expect(first?.subtitles).toEqual({ languages: ["it", "en"], automatic: true, mode: "file" });
  });

  describe("notice about links found in the page", () => {
    const NOTICE = /Videos found on the page: the list may be incomplete/;
    const pageLinks = (n: number): PlaylistResult => ({
      ...makePlaylist(n),
      extractor: PAGE_LINKS_EXTRACTOR,
    });

    it("appears for downvid:page, without showing the extractor or the alert role", () => {
      renderChoices(pageLinks(3));
      expect(screen.getByText(NOTICE)).toBeTruthy();
      expect(screen.queryByText(/downvid:page/)).toBeNull();
      expect(screen.queryByRole("alert")).toBeNull();
    });

    it("does not appear for other playlists", async () => {
      renderChoices({ ...makePlaylist(3), extractor: "youtube:tab" });
      await Promise.resolve();
      expect(screen.queryByText(NOTICE)).toBeNull();
    });

    it("selection and download work like for other playlists", async () => {
      const user = userEvent.setup();
      renderChoices(pageLinks(3));
      await user.click(screen.getByRole("checkbox", { name: /^1\. / }));
      expect(screen.getByText("2 selected")).toBeTruthy();
      await user.click(screen.getByRole("button", { name: "Download 2 items" }));
      await waitFor(() => expect(mocks.enqueue).toHaveBeenCalledTimes(1));
      expect(enqueued()).toHaveLength(2);
    });
  });
});
