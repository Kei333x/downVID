import { act, cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { DownloadStatus } from "@/bindings";
import { i18n } from "@/i18n";
import { DownloadRow } from "./DownloadRow";
import { makeRow } from "./fixtures";

afterEach(cleanup);

const EXPECTED: Record<DownloadStatus, string[]> = {
  queued: ["Pause", "Cancel", "Remove"],
  analyzing: ["Pause", "Cancel", "Remove"],
  downloading: ["Pause", "Cancel", "Remove"],
  postprocessing: ["Pause", "Cancel", "Remove"],
  paused: ["Resume", "Cancel", "Remove"],
  error: ["Retry", "Cancel", "Remove"],
  done: ["Open", "Show in folder", "Remove"],
  canceled: ["Remove"],
};

describe("DownloadRow", () => {
  for (const [status, labels] of Object.entries(EXPECTED) as Array<[DownloadStatus, string[]]>) {
    it(`shows the right actions for the ${status} status`, () => {
      render(
        <DownloadRow
          row={makeRow({ status })}
          selected={false}
          onSelect={vi.fn()}
          onAction={vi.fn()}
        />,
      );
      const shown = screen.getAllByRole("button").map((b) => b.textContent);
      expect(shown).toEqual(labels);
    });
  }

  it("notifies the chosen action with the row", () => {
    const onAction = vi.fn();
    const row = makeRow({ status: "paused" });
    render(<DownloadRow row={row} selected={false} onSelect={vi.fn()} onAction={onAction} />);
    fireEvent.click(screen.getByRole("button", { name: /Resume/ }));
    expect(onAction).toHaveBeenCalledWith("resume", row);
  });

  it("uses the URL if the title is missing and shows speed and ETA while downloading", () => {
    const row = makeRow({
      title: null,
      status: "downloading",
      progress: 0.4,
      bytesDone: 400,
      bytesTotal: 1000,
      speedBps: 2.4 * 1024 * 1024,
      etaS: 80,
    });
    render(<DownloadRow row={row} selected onSelect={vi.fn()} onAction={vi.fn()} />);
    expect(screen.getByText("https://example.com/watch?v=1")).toBeTruthy();
    expect(screen.getByText("2.4 MB/s")).toBeTruthy();
    expect(screen.getByText("1 min 20 s")).toBeTruthy();
    expect(screen.getByRole("progressbar").getAttribute("aria-valuenow")).toBe("40");
  });

  it("shows the error message with an expandable detail", () => {
    const row = makeRow({
      status: "error",
      error: { code: "network", message: "Network unavailable", detail: "technical detail" },
    });
    render(<DownloadRow row={row} selected={false} onSelect={vi.fn()} onAction={vi.fn()} />);
    expect(screen.getByText("Network unavailable")).toBeTruthy();
    expect(screen.getByText("technical detail")).toBeTruthy();
    // In the virtualized list it must not become an assertive announcement for every row.
    expect(screen.queryByRole("alert")).toBeNull();
  });
});

describe("DownloadRow: selection", () => {
  it("the selected row has an accent indicator besides the background (WCAG 1.4.11)", () => {
    const { rerender } = render(
      <DownloadRow row={makeRow()} selected onSelect={vi.fn()} onAction={vi.fn()} />,
    );
    const item = screen.getByRole("listitem");
    expect(item.getAttribute("aria-current")).toBe("true");
    expect(item.className).toContain("var(--color-accent)");
    rerender(
      <DownloadRow row={makeRow()} selected={false} onSelect={vi.fn()} onAction={vi.fn()} />,
    );
    expect(screen.getByRole("listitem").className).not.toContain("var(--color-accent)");
  });
});

describe("DownloadRow: Sign in action", () => {
  const errorRow = (
    code: "loginRequired" | "ageRestricted" | "private" | "rateLimited" | "network",
  ) =>
    makeRow({
      status: "error",
      url: "https://www.youtube.com/watch?v=1",
      error: { code, message: "Sign-in required", detail: null },
    });

  for (const code of ["loginRequired", "ageRestricted", "private", "rateLimited"] as const) {
    it(`with error ${code} it offers Sign in to the domain`, () => {
      const onLogin = vi.fn();
      render(
        <DownloadRow
          row={errorRow(code)}
          selected={false}
          onSelect={vi.fn()}
          onAction={vi.fn()}
          onLogin={onLogin}
        />,
      );
      fireEvent.click(screen.getByRole("button", { name: "Sign in to youtube.com" }));
      expect(onLogin).toHaveBeenCalledWith("youtube.com");
    });
  }

  it("with other errors it does not show it", () => {
    render(
      <DownloadRow
        row={errorRow("network")}
        selected={false}
        onSelect={vi.fn()}
        onAction={vi.fn()}
        onLogin={vi.fn()}
      />,
    );
    expect(screen.queryByRole("button", { name: /^Sign in to/ })).toBeNull();
  });
});

describe("DownloadRow: playlist and subtitles", () => {
  it("shows the parent playlist and the subtitle languages", () => {
    const row = makeRow({
      playlist: { title: "A playlist", index: 3, count: 12 },
      subtitles: { languages: ["it", "en"], automatic: false, mode: "file" },
    });
    render(<DownloadRow row={row} selected={false} onSelect={vi.fn()} onAction={vi.fn()} />);
    expect(screen.getByText("A playlist · 3/12")).toBeTruthy();
    expect(screen.getByText("Subtitles: it, en")).toBeTruthy();
  });

  it("without playlist or subtitles it shows none of this", () => {
    render(<DownloadRow row={makeRow()} selected={false} onSelect={vi.fn()} onAction={vi.fn()} />);
    expect(screen.queryByText(/Subtitles:/)).toBeNull();
    expect(screen.queryByText(/\d+\/\d+/)).toBeNull();
  });
});

describe("DownloadRow: completed file", () => {
  it("Open and Show in folder notify the action with the row", () => {
    const onAction = vi.fn();
    const row = makeRow({ status: "done" });
    render(<DownloadRow row={row} selected={false} onSelect={vi.fn()} onAction={onAction} />);
    fireEvent.click(screen.getByRole("button", { name: /^Open/ }));
    expect(onAction).toHaveBeenLastCalledWith("open", row);
    fireEvent.click(screen.getByRole("button", { name: /^Show in folder/ }));
    expect(onAction).toHaveBeenLastCalledWith("reveal", row);
  });

  it("double-clicking the completed row opens the file", () => {
    const onAction = vi.fn();
    const row = makeRow({ status: "done" });
    render(<DownloadRow row={row} selected={false} onSelect={vi.fn()} onAction={onAction} />);
    fireEvent.doubleClick(screen.getByRole("listitem"));
    expect(onAction).toHaveBeenCalledWith("open", row);
  });

  it("double-clicking a non-completed row does nothing", () => {
    const onAction = vi.fn();
    render(
      <DownloadRow
        row={makeRow({ status: "downloading" })}
        selected={false}
        onSelect={vi.fn()}
        onAction={onAction}
      />,
    );
    fireEvent.doubleClick(screen.getByRole("listitem"));
    expect(onAction).not.toHaveBeenCalled();
  });
});

describe("DownloadRow: keyboard focus", () => {
  const view = (status: DownloadStatus) => (
    <DownloadRow row={makeRow({ status })} selected={false} onSelect={vi.fn()} onAction={vi.fn()} />
  );

  it("after Pause the focus stays on the button, which becomes Resume", () => {
    const { rerender } = render(view("downloading"));
    const pause = screen.getByRole("button", { name: /^Pause/ });
    pause.focus();
    rerender(view("paused"));
    const resume = screen.getByRole("button", { name: /^Resume/ });
    expect(document.activeElement).toBe(resume);
    expect(resume).toBe(pause);
  });

  it("if the focused action disappears, the focus moves to the first remaining action", () => {
    const { rerender } = render(view("error"));
    screen.getByRole("button", { name: /^Retry/ }).focus();
    rerender(view("queued"));
    expect(document.activeElement).toBe(screen.getByRole("button", { name: /^Pause/ }));
  });

  it("does not steal the focus if it was not on the row", () => {
    const { rerender } = render(view("downloading"));
    rerender(view("paused"));
    expect(document.activeElement).toBe(document.body);
  });
});

describe("DownloadRow: double click on the actions", () => {
  it("does not also open the file", () => {
    const onAction = vi.fn();
    render(
      <DownloadRow
        row={makeRow({ status: "done", title: "One" })}
        selected={false}
        onSelect={vi.fn()}
        onAction={onAction}
      />,
    );
    fireEvent.doubleClick(screen.getByRole("button", { name: "Show in folder: One" }));
    expect(onAction).not.toHaveBeenCalled();
  });

  it("says that a completed video has no sound, in the language of the interface", async () => {
    const row = makeRow({ status: "done", notice: "noSound" });
    const view = () => (
      <DownloadRow row={row} selected={false} onSelect={vi.fn()} onAction={vi.fn()} />
    );
    const { rerender } = render(view());
    expect(screen.getByText("No sound in this video").className).toContain("text-muted");
    await act(() => i18n.changeLanguage("it"));
    rerender(view());
    expect(screen.getByText("Questo video non ha audio")).toBeTruthy();
    await act(() => i18n.changeLanguage("en"));
  });

  it("shows no notice without one", () => {
    render(
      <DownloadRow
        row={makeRow({ status: "done" })}
        selected={false}
        onSelect={vi.fn()}
        onAction={vi.fn()}
      />,
    );
    expect(screen.queryByText("No sound in this video")).toBeNull();
  });
});
