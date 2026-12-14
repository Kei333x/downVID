import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { act, cleanup, renderHook, waitFor } from "@testing-library/react";
import type { ReactNode } from "react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { useDownloadActions } from "./api";
import { useNotice } from "./store";

const mocks = vi.hoisted(() => ({ openFile: vi.fn(), revealInFolder: vi.fn() }));

vi.mock("@/bindings", () => ({ commands: mocks, events: {} }));

const ID = "01900000-0000-7000-8000-000000000001";

function wrapper({ children }: { children: ReactNode }) {
  const client = new QueryClient();
  return <QueryClientProvider client={client}>{children}</QueryClientProvider>;
}

beforeEach(() => {
  mocks.openFile.mockReset();
  mocks.revealInFolder.mockReset();
  useNotice.setState({ error: null });
});

afterEach(cleanup);

describe("useDownloadActions: Open and Show in folder", () => {
  it("open calls openFile with the id", async () => {
    mocks.openFile.mockResolvedValue({ status: "ok", data: null });
    const { result } = renderHook(() => useDownloadActions(), { wrapper });
    act(() => result.current.open(ID));
    await waitFor(() => expect(mocks.openFile).toHaveBeenCalledWith(ID));
    expect(useNotice.getState().error).toBeNull();
  });

  it("reveal calls revealInFolder with the id", async () => {
    mocks.revealInFolder.mockResolvedValue({ status: "ok", data: null });
    const { result } = renderHook(() => useDownloadActions(), { wrapper });
    act(() => result.current.reveal(ID));
    await waitFor(() => expect(mocks.revealInFolder).toHaveBeenCalledWith(ID));
  });

  it("shows the backend message if the file does not open", async () => {
    mocks.openFile.mockResolvedValue({
      status: "error",
      error: { code: "unknown", message: "The file no longer exists.", detail: null },
    });
    const { result } = renderHook(() => useDownloadActions(), { wrapper });
    act(() => result.current.open(ID));
    await waitFor(() =>
      expect(useNotice.getState().error?.message).toBe("The file no longer exists."),
    );
  });
});
