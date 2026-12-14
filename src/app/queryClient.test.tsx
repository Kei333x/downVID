import { onlineManager, QueryClientProvider, useMutation } from "@tanstack/react-query";
import { fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import { createQueryClient } from "./queryClient";

afterEach(() => onlineManager.setOnline(true));

function Probe({ fn }: { fn: () => Promise<string> }) {
  const m = useMutation({ mutationFn: fn });
  return (
    <button type="button" onClick={() => m.mutate()}>
      {m.isSuccess ? "done" : "go"}
    </button>
  );
}

describe("createQueryClient", () => {
  it("mutations also run with WebView2 offline", async () => {
    onlineManager.setOnline(false);
    const fn = vi.fn().mockResolvedValue("ok");
    render(
      <QueryClientProvider client={createQueryClient()}>
        <Probe fn={fn} />
      </QueryClientProvider>,
    );
    fireEvent.click(screen.getByRole("button", { name: "go" }));
    await waitFor(() => expect(fn).toHaveBeenCalledTimes(1));
    expect(await screen.findByRole("button", { name: "done" })).toBeTruthy();
  });

  it("queries do not retry and do not depend on the network", () => {
    const opts = createQueryClient().getDefaultOptions();
    expect(opts.queries?.retry).toBe(false);
    expect(opts.queries?.networkMode).toBe("always");
  });
});
