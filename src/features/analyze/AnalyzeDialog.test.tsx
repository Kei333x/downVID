import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import {
  act,
  cleanup,
  fireEvent,
  render,
  renderHook,
  screen,
  waitFor,
} from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { Analysis_Serialize } from "@/bindings";
import { useOpenLogin } from "../accounts/api";
import { useLoginWindow } from "../accounts/store";
import { AnalyzeDialog } from "./AnalyzeDialog";

const mocks = vi.hoisted(() => ({
  analyzeUrl: vi.fn(),
  defaultOutputDir: vi.fn(),
  enqueue: vi.fn(),
  openLoginWindow: vi.fn(),
  saveLogin: vi.fn(),
  cancelLogin: vi.fn(),
}));

vi.mock("@/bindings", () => ({ commands: mocks, events: {} }));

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
    thumbnail: "https://example.com/t.jpg",
    uploadDate: null,
    isLive: false,
    formats: [],
    subtitles: [],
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
      {
        label: "720p",
        height: 720,
        fps: null,
        dynamicRange: "sdr",
        codec: "avc",
        videoFormatId: "136",
        audioFormatId: "140",
        estimatedSize: null,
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

function renderDialog(onClose = vi.fn(), url = URL_IN) {
  const client = new QueryClient({ defaultOptions: { queries: { retry: false } } });
  render(
    <QueryClientProvider client={client}>
      <AnalyzeDialog url={url} onClose={onClose} />
    </QueryClientProvider>,
  );
  return onClose;
}

beforeEach(() => {
  mocks.analyzeUrl.mockReset();
  mocks.defaultOutputDir
    .mockReset()
    .mockResolvedValue({ status: "ok", data: "C:\\Video\\downVID" });
  mocks.enqueue.mockReset().mockResolvedValue({ status: "ok", data: [] });
  mocks.openLoginWindow.mockReset().mockResolvedValue({ status: "ok", data: null });
  mocks.saveLogin.mockReset().mockResolvedValue({
    status: "ok",
    data: { domain: "youtube.com", cookieCount: 3, savedAt: 1 },
  });
  mocks.cancelLogin.mockReset().mockResolvedValue({ status: "ok", data: null });
});
afterEach(cleanup);

describe("AnalyzeDialog", () => {
  it("video: picks a quality and queues the expected NewDownload", async () => {
    mocks.analyzeUrl.mockResolvedValue({ status: "ok", data: VIDEO });
    const onClose = renderDialog();

    expect(screen.getByText("Analyzing…")).toBeTruthy();
    await screen.findByText("Video title");
    expect(mocks.analyzeUrl).toHaveBeenCalledWith(URL_IN);

    fireEvent.click(screen.getByRole("radio", { name: /720p/ }));
    fireEvent.click(screen.getByRole("button", { name: "Download" }));

    await waitFor(() => expect(mocks.enqueue).toHaveBeenCalledTimes(1));
    expect(mocks.enqueue).toHaveBeenCalledWith([
      {
        url: URL_IN,
        extractor: "youtube",
        mediaId: "abc",
        title: "Video title",
        uploader: "Author",
        durationS: 80,
        thumbnailUrl: "https://example.com/t.jpg",
        request: { mode: "exact", videoFormatId: "136", audioFormatId: "140", container: "mp4" },
        qualityLabel: "720p",
        outputDir: "C:\\Video\\downVID",
        priority: 0,
        subtitles: null,
      },
    ]);
    await waitFor(() => expect(onClose).toHaveBeenCalled());
  });

  it("video: the MKV container ends up in the request", async () => {
    mocks.analyzeUrl.mockResolvedValue({ status: "ok", data: VIDEO });
    renderDialog();
    await screen.findByText("Video title");

    fireEvent.change(screen.getByLabelText("Container"), { target: { value: "mkv" } });
    fireEvent.click(screen.getByRole("button", { name: "Download" }));

    await waitFor(() => expect(mocks.enqueue).toHaveBeenCalled());
    const [downloads] = mocks.enqueue.mock.calls[0] ?? [];
    expect(downloads[0].request).toEqual({
      mode: "exact",
      videoFormatId: "137",
      audioFormatId: "140",
      container: "mkv",
    });
  });

  it("audio: quick conversion to MP3 320", async () => {
    mocks.analyzeUrl.mockResolvedValue({ status: "ok", data: VIDEO });
    renderDialog();
    await screen.findByText("Video title");

    fireEvent.click(screen.getByRole("tab", { name: "Audio" }));
    fireEvent.click(screen.getByRole("radio", { name: /MP3 320/ }));
    fireEvent.click(screen.getByRole("button", { name: "Download" }));

    await waitFor(() => expect(mocks.enqueue).toHaveBeenCalled());
    const [downloads] = mocks.enqueue.mock.calls[0] ?? [];
    expect(downloads[0].request).toEqual({ mode: "audio", container: "mp3", bitrateK: 320 });
    expect(downloads[0].qualityLabel).toBe("MP3 320");
  });

  it("audio: exact copy of the track", async () => {
    mocks.analyzeUrl.mockResolvedValue({ status: "ok", data: VIDEO });
    renderDialog();
    await screen.findByText("Video title");

    fireEvent.click(screen.getByRole("tab", { name: "Audio" }));
    fireEvent.click(screen.getByRole("button", { name: "Download" }));

    await waitFor(() => expect(mocks.enqueue).toHaveBeenCalled());
    const [downloads] = mocks.enqueue.mock.calls[0] ?? [];
    expect(downloads[0].request).toEqual({
      mode: "exact",
      videoFormatId: null,
      audioFormatId: "251",
      container: "opus",
    });
  });

  it("long analysis: after 10 s it explains that it is looking for the video in the page", () => {
    vi.useFakeTimers();
    try {
      mocks.analyzeUrl.mockReturnValue(new Promise(() => {}));
      renderDialog();
      expect(screen.queryByText(/downVID looks for the video in the page/)).toBeNull();
      act(() => vi.advanceTimersByTime(10_000));
      expect(screen.getByText(/downVID looks for the video in the page/)).toBeTruthy();
    } finally {
      vi.useRealTimers();
    }
  });

  it("playlist: shows title, author and number of items", async () => {
    mocks.analyzeUrl.mockResolvedValue({
      status: "ok",
      data: {
        result: {
          kind: "playlist",
          id: "pl",
          extractor: "youtube",
          webpageUrl: URL_IN,
          title: "A playlist",
          uploader: "Author",
          entryCount: 12,
          entries: [],
        },
        choices: null,
      } satisfies Analysis_Serialize,
    });
    renderDialog();

    await screen.findByText("A playlist");
    expect(screen.getByText(/Author · 12 items/)).toBeTruthy();
    expect(mocks.enqueue).not.toHaveBeenCalled();
  });

  describe("subtitles", () => {
    const withSubs: Analysis_Serialize = {
      ...VIDEO,
      result: {
        ...(VIDEO.result as Extract<Analysis_Serialize["result"], { kind: "video" }>),
        subtitles: [
          { lang: "it", name: "Italian", automatic: false, exts: ["vtt"] },
          { lang: "en", name: null, automatic: false, exts: ["vtt"] },
          { lang: "en-orig", name: "English (original)", automatic: true, exts: ["vtt"] },
          { lang: "de", name: "German", automatic: true, exts: ["vtt"] },
        ],
      },
    };

    it("no tab if the video has no subtitles", async () => {
      mocks.analyzeUrl.mockResolvedValue({ status: "ok", data: VIDEO });
      renderDialog();
      await screen.findByText("Video title");
      expect(screen.queryByRole("tab", { name: "Subtitles" })).toBeNull();
    });

    it("lists manual and automatic -orig, without translated automatic ones", async () => {
      mocks.analyzeUrl.mockResolvedValue({ status: "ok", data: withSubs });
      renderDialog();
      await screen.findByText("Video title");
      fireEvent.click(screen.getByRole("tab", { name: "Subtitles" }));

      const boxes = screen.getAllByRole("checkbox") as HTMLInputElement[];
      expect(boxes.map((b) => b.parentElement?.textContent)).toEqual([
        "Italianit",
        "enen",
        "English (original) (automatic)en-orig",
      ]);
      expect(boxes.every((b) => !b.checked)).toBe(true);
    });

    it("file: enqueue with the expected SubtitleRequest", async () => {
      mocks.analyzeUrl.mockResolvedValue({ status: "ok", data: withSubs });
      renderDialog();
      await screen.findByText("Video title");
      fireEvent.click(screen.getByRole("tab", { name: "Subtitles" }));
      fireEvent.click(screen.getByRole("checkbox", { name: /Italian/ }));
      fireEvent.click(screen.getByRole("button", { name: "Download" }));

      await waitFor(() => expect(mocks.enqueue).toHaveBeenCalled());
      const [downloads] = mocks.enqueue.mock.calls[0] ?? [];
      expect(downloads[0].subtitles).toEqual({
        languages: ["it"],
        automatic: false,
        mode: "file",
      });
    });

    it("embed with an automatic one: automatic true", async () => {
      mocks.analyzeUrl.mockResolvedValue({ status: "ok", data: withSubs });
      renderDialog();
      await screen.findByText("Video title");
      fireEvent.click(screen.getByRole("tab", { name: "Subtitles" }));
      fireEvent.click(screen.getByRole("checkbox", { name: /Italian/ }));
      fireEvent.click(screen.getByRole("checkbox", { name: /original/ }));
      fireEvent.click(screen.getByRole("radio", { name: /Embedded/ }));
      fireEvent.click(screen.getByRole("button", { name: "Download" }));

      await waitFor(() => expect(mocks.enqueue).toHaveBeenCalled());
      const [downloads] = mocks.enqueue.mock.calls[0] ?? [];
      expect(downloads[0].subtitles).toEqual({
        languages: ["it", "en-orig"],
        automatic: true,
        mode: "embed",
      });
      expect(downloads[0].request.mode).toBe("exact");
    });

    it("without choices: subtitles null", async () => {
      mocks.analyzeUrl.mockResolvedValue({ status: "ok", data: withSubs });
      renderDialog();
      await screen.findByText("Video title");
      fireEvent.click(screen.getByRole("button", { name: "Download" }));
      await waitFor(() => expect(mocks.enqueue).toHaveBeenCalled());
      const [downloads] = mocks.enqueue.mock.calls[0] ?? [];
      expect(downloads[0].subtitles).toBeNull();
    });

    it("with audio, Embedded is not available and the mode is File", async () => {
      mocks.analyzeUrl.mockResolvedValue({ status: "ok", data: withSubs });
      renderDialog();
      await screen.findByText("Video title");
      fireEvent.click(screen.getByRole("tab", { name: "Subtitles" }));
      fireEvent.click(screen.getByRole("radio", { name: /Embedded/ }));
      fireEvent.click(screen.getByRole("checkbox", { name: /Italian/ }));
      fireEvent.click(screen.getByRole("tab", { name: "Audio" }));
      fireEvent.click(screen.getByRole("tab", { name: "Subtitles" }));

      expect((screen.getByRole("radio", { name: /Embedded/ }) as HTMLInputElement).disabled).toBe(
        true,
      );
      expect((screen.getByRole("radio", { name: /Separate/ }) as HTMLInputElement).checked).toBe(
        true,
      );

      fireEvent.click(screen.getByRole("button", { name: "Download" }));
      await waitFor(() => expect(mocks.enqueue).toHaveBeenCalled());
      const [downloads] = mocks.enqueue.mock.calls[0] ?? [];
      expect(downloads[0].subtitles.mode).toBe("file");
      expect(downloads[0].request.audioFormatId).toBe("251");
    });
  });

  it("error: shows the message and Retry reruns the analysis", async () => {
    mocks.analyzeUrl.mockResolvedValueOnce({
      status: "error",
      error: { code: "network", message: "Connection lost", detail: "dns" },
    });
    renderDialog();

    const alert = await screen.findByRole("alert");
    expect(alert.textContent).toContain("Connection lost");
    expect(alert.textContent).not.toContain("{");

    mocks.analyzeUrl.mockResolvedValueOnce({ status: "ok", data: VIDEO });
    fireEvent.click(screen.getByRole("button", { name: "Retry" }));

    await screen.findByText("Video title");
    expect(mocks.analyzeUrl).toHaveBeenCalledTimes(2);
  });

  it("Cancel during the analysis closes the dialog", () => {
    mocks.analyzeUrl.mockReturnValue(new Promise(() => {}));
    const onClose = renderDialog();
    fireEvent.click(screen.getByRole("button", { name: "Cancel" }));
    expect(onClose).toHaveBeenCalled();
  });

  describe("sign-in inside the dialog", () => {
    const PLAYLIST_URL = "https://www.youtube.com/playlist?list=PLabc";
    const failWith = (code: string) =>
      mocks.analyzeUrl.mockResolvedValueOnce({
        status: "error",
        error: { code, message: "Sign-in required", detail: null },
      });
    const PLAYLIST: Analysis_Serialize = {
      result: {
        kind: "playlist",
        id: "pl",
        extractor: "youtube",
        webpageUrl: PLAYLIST_URL,
        title: "A private playlist",
        uploader: "Author",
        entryCount: 2,
        entries: [],
      },
      choices: null,
    };
    const flush = () => act(async () => {});
    const signInButton = () => screen.queryByRole("button", { name: "Sign in to youtube.com" });

    for (const code of ["loginRequired", "ageRestricted", "private", "rateLimited"]) {
      it(`with error ${code} it offers Sign in to the domain`, async () => {
        failWith(code);
        renderDialog(vi.fn(), PLAYLIST_URL);
        await screen.findByRole("alert");
        expect(signInButton()).not.toBeNull();
      });
    }

    for (const code of ["unavailable", "network"]) {
      it(`with error ${code} it does not offer Sign in`, async () => {
        failWith(code);
        renderDialog(vi.fn(), PLAYLIST_URL);
        await screen.findByRole("alert");
        await flush();
        expect(signInButton()).toBeNull();
      });
    }

    it("a youtu.be link offers Sign in to youtube.com", async () => {
      failWith("private");
      renderDialog(vi.fn(), "https://youtu.be/abc123");
      await screen.findByRole("alert");
      expect(signInButton()).not.toBeNull();
    });

    it("click: opens the sign-in window and shows the instruction", async () => {
      const user = userEvent.setup();
      failWith("private");
      renderDialog(vi.fn(), PLAYLIST_URL);
      await screen.findByRole("alert");

      await user.click(signInButton() as HTMLElement);

      expect(mocks.openLoginWindow).toHaveBeenCalledWith("https://youtube.com/");
      const status = await screen.findByRole("status");
      expect(status.textContent).toContain("youtube.com");
      expect(screen.getByRole("button", { name: "I've signed in" })).toBeTruthy();
      expect(signInButton()).toBeNull();
    });

    it("I've signed in: saves and repeats the analysis, then shows the playlist", async () => {
      const user = userEvent.setup();
      failWith("private");
      renderDialog(vi.fn(), PLAYLIST_URL);
      await screen.findByRole("alert");
      await user.click(signInButton() as HTMLElement);
      await screen.findByRole("button", { name: "I've signed in" });

      mocks.analyzeUrl.mockResolvedValueOnce({ status: "ok", data: PLAYLIST });
      await user.click(screen.getByRole("button", { name: "I've signed in" }));

      await screen.findByText("A private playlist");
      expect(mocks.saveLogin).toHaveBeenCalledTimes(1);
      expect(mocks.analyzeUrl).toHaveBeenCalledTimes(2);
    });

    it("saveLogin failed: error visible, wait kept, analysis not repeated", async () => {
      const user = userEvent.setup();
      failWith("private");
      renderDialog(vi.fn(), PLAYLIST_URL);
      await screen.findByRole("alert");
      await user.click(signInButton() as HTMLElement);
      await screen.findByRole("button", { name: "I've signed in" });

      mocks.saveLogin.mockResolvedValueOnce({
        status: "error",
        error: { code: "unknown", message: "Sign-in not completed yet", detail: null },
      });
      await user.click(screen.getByRole("button", { name: "I've signed in" }));

      const alert = await screen.findByRole("alert");
      expect(alert.textContent).toContain("Sign-in not completed yet");
      await flush();
      expect(screen.getByRole("button", { name: "I've signed in" })).toBeTruthy();
      expect(mocks.analyzeUrl).toHaveBeenCalledTimes(1);
    });

    it("sign-in window closed manually: leaves the wait and Sign in returns", async () => {
      const user = userEvent.setup();
      failWith("private");
      renderDialog(vi.fn(), PLAYLIST_URL);
      await screen.findByRole("alert");
      await user.click(signInButton() as HTMLElement);
      await screen.findByRole("button", { name: "I've signed in" });

      mocks.saveLogin.mockResolvedValueOnce({
        status: "error",
        error: { code: "unknown", message: "No login window is open", detail: null },
      });
      await user.click(screen.getByRole("button", { name: "I've signed in" }));

      await screen.findByText("The sign-in window was closed");
      await flush();
      expect(screen.queryByRole("button", { name: "I've signed in" })).toBeNull();
      expect(signInButton()).not.toBeNull();
      expect(mocks.analyzeUrl).toHaveBeenCalledTimes(1);

      await user.click(screen.getByRole("button", { name: "Close" }));
      await flush();
      expect(mocks.cancelLogin).not.toHaveBeenCalled();
    });

    it("Cancel: closes the sign-in window and the error returns with Sign in", async () => {
      const user = userEvent.setup();
      failWith("private");
      renderDialog(vi.fn(), PLAYLIST_URL);
      await screen.findByRole("alert");
      await user.click(signInButton() as HTMLElement);
      await screen.findByRole("button", { name: "I've signed in" });

      await user.click(screen.getByRole("button", { name: "Cancel" }));

      await screen.findByRole("alert");
      expect(mocks.cancelLogin).toHaveBeenCalledTimes(1);
      expect(signInButton()).not.toBeNull();
      expect(mocks.analyzeUrl).toHaveBeenCalledTimes(1);
    });

    it("closing the Analyze dialog while waiting cancels the sign-in", async () => {
      const user = userEvent.setup();
      failWith("private");
      const onClose = renderDialog(vi.fn(), PLAYLIST_URL);
      await screen.findByRole("alert");
      await user.click(signInButton() as HTMLElement);
      await screen.findByRole("button", { name: "I've signed in" });

      await user.keyboard("{Escape}");

      expect(onClose).toHaveBeenCalled();
      expect(mocks.cancelLogin).toHaveBeenCalledTimes(1);
    });

    it("closing without having opened the sign-in does not call cancelLogin", async () => {
      const user = userEvent.setup();
      failWith("private");
      const onClose = renderDialog(vi.fn(), PLAYLIST_URL);
      await screen.findByRole("alert");

      await user.click(screen.getByRole("button", { name: "Close" }));
      await flush();

      expect(onClose).toHaveBeenCalled();
      expect(mocks.cancelLogin).not.toHaveBeenCalled();
    });

    it("openLoginWindow rejected: shows the error and stays on the analysis error", async () => {
      const user = userEvent.setup();
      failWith("private");
      mocks.openLoginWindow.mockResolvedValueOnce({
        status: "error",
        error: { code: "unknown", message: "A sign-in window is already open", detail: null },
      });
      renderDialog(vi.fn(), PLAYLIST_URL);
      await screen.findByRole("alert");

      await user.click(signInButton() as HTMLElement);

      await screen.findByText("A sign-in window is already open");
      expect(signInButton()).not.toBeNull();
      expect(screen.queryByRole("button", { name: "I've signed in" })).toBeNull();
    });
  });
});

describe("AnalyzeDialog: closed while the sign-in window is opening", () => {
  it("cancels the sign-in once the window has opened", async () => {
    useLoginWindow.setState({ pendingDomain: null });
    mocks.analyzeUrl.mockReset().mockResolvedValue({
      status: "error",
      error: { code: "private", message: "Private", detail: null },
    });
    mocks.cancelLogin.mockReset().mockResolvedValue({ status: "ok", data: null });
    let opened: (value: unknown) => void = () => {};
    mocks.openLoginWindow.mockReset().mockReturnValue(new Promise((r) => (opened = r)));
    const client = new QueryClient({ defaultOptions: { queries: { retry: false } } });
    const view = render(
      <QueryClientProvider client={client}>
        <AnalyzeDialog url="https://www.youtube.com/watch?v=1" onClose={() => view.unmount()} />
      </QueryClientProvider>,
    );
    fireEvent.click(await screen.findByRole("button", { name: "Sign in to youtube.com" }));
    await waitFor(() => expect(mocks.openLoginWindow).toHaveBeenCalled());
    fireEvent.click(screen.getByRole("button", { name: "Close" }));
    expect(mocks.cancelLogin).not.toHaveBeenCalled();
    await act(async () => opened({ status: "ok", data: null }));
    await waitFor(() => expect(mocks.cancelLogin).toHaveBeenCalledTimes(1));
    expect(useLoginWindow.getState().pendingDomain).toBeNull();
  });

  it("leaves the sign-in to Settings if the window cannot be closed", async () => {
    useLoginWindow.setState({ pendingDomain: null });
    const failure = { status: "error", error: { code: "unknown", message: "x", detail: null } };
    mocks.openLoginWindow.mockReset().mockResolvedValue({ status: "ok", data: null });
    mocks.cancelLogin.mockReset().mockResolvedValue(failure);
    const client = new QueryClient();
    const { result } = renderHook(() => useOpenLogin(), {
      wrapper: ({ children }) => (
        <QueryClientProvider client={client}>{children}</QueryClientProvider>
      ),
    });
    act(() =>
      result.current.mutate({
        url: "https://youtube.com/",
        domain: "youtube.com",
        abandoned: () => true,
      }),
    );
    await waitFor(() => expect(useLoginWindow.getState().pendingDomain).toBe("youtube.com"));
    useLoginWindow.setState({ pendingDomain: null });
  });
});
