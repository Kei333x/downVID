import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import { Modal } from "@/components/ui/Modal";
import { PlaylistChoices } from "./PlaylistChoices";
import type { PlaylistResult } from "./types";

vi.mock("@/bindings", () => ({ commands: {}, events: {} }));

const PLAYLIST = {
  kind: "playlist",
  title: "List",
  uploader: null,
  extractor: "youtube",
  entryCount: 0,
  entries: [],
} as unknown as PlaylistResult;

afterEach(cleanup);

describe("playlist search field", () => {
  it("Esc clears a non-empty search before it closes the dialog", () => {
    const onClose = vi.fn();
    render(
      <QueryClientProvider client={new QueryClient()}>
        <Modal title="Analysis" onClose={onClose}>
          <PlaylistChoices playlist={PLAYLIST} onClose={onClose} />
        </Modal>
      </QueryClientProvider>,
    );
    const search = screen.getByRole("searchbox") as HTMLInputElement;
    fireEvent.change(search, { target: { value: "abc" } });
    fireEvent.keyDown(search, { key: "Escape" });
    expect(search.value).toBe("");
    expect(onClose).not.toHaveBeenCalled();
    fireEvent.keyDown(search, { key: "Escape" });
    expect(onClose).toHaveBeenCalledTimes(1);
  });
});
