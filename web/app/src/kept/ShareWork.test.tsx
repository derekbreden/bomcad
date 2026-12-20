import { useState } from "react";
import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import { ShareWork } from "./ShareWork";

afterEach(() => {
  cleanup();
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
});

function ShareHarness({ link }: { link: string }) {
  const [open, setOpen] = useState(false);
  return (
    <ShareWork
      link={link}
      title="Garage workshop wiring"
      subtitle="Estimate · Dave Miller"
      noun="estimate"
      labels={{ share: "Share with customer", copy: "Copy customer link", copied: "Customer link copied" }}
      codeOpen={open}
      onCodeOpen={setOpen}
    />
  );
}

it("copies immediately and opens the share modal with selectable URL and preview on mobile tap", async () => {
  const url = "https://bomcad.com/quoting-software/#customer=abc123";
  const writeText = vi.fn().mockResolvedValue(undefined);
  const onPreview = vi.fn();
  vi.stubGlobal("navigator", { share: vi.fn(), clipboard: { writeText } });
  vi.stubGlobal("matchMedia", vi.fn(() => ({ matches: true })));

  function PreviewHarness() {
    const [open, setOpen] = useState(false);
    return (
      <ShareWork
        link={url}
        title="Garage workshop wiring"
        subtitle="Estimate · Dave Miller"
        noun="estimate"
        labels={{ share: "Share with customer", copy: "Copy customer link", copied: "Customer link copied" }}
        previewLabel="Preview customer view"
        onPreview={onPreview}
        codeOpen={open}
        onCodeOpen={setOpen}
      />
    );
  }

  render(<PreviewHarness />);
  fireEvent.click(screen.getByRole("button", { name: /Share with customer/i }));

  await waitFor(() => expect(writeText).toHaveBeenCalledWith(url));
  expect(await screen.findByDisplayValue(url)).toHaveAttribute("readonly");
  expect(screen.getAllByRole("button", { name: /Customer link copied/i }).length).toBeGreaterThanOrEqual(1);
  expect(screen.getByRole("status")).toHaveTextContent("Customer link copied");
  fireEvent.click(screen.getByRole("button", { name: "Preview customer view" }));
  expect(onPreview).toHaveBeenCalledWith(url);
});

it("always shows the selectable URL and copies directly inside the QR modal", async () => {
  const url = "https://bomcad.com/quoting-software/#customer=xyz789";
  const writeText = vi.fn().mockResolvedValue(undefined);
  vi.stubGlobal("navigator", { clipboard: { writeText } });
  vi.stubGlobal("matchMedia", vi.fn(() => ({ matches: false })));

  render(<ShareHarness link={url} />);
  fireEvent.click(screen.getByRole("button", { name: "QR code" }));

  const input = await screen.findByDisplayValue(url);
  expect(input).toHaveAttribute("readonly");
  const modalCopyButtons = screen.getAllByRole("button", { name: /Copy customer link/i });
  fireEvent.click(modalCopyButtons[modalCopyButtons.length - 1]);
  await waitFor(() => expect(writeText).toHaveBeenCalledWith(url));
  expect(await screen.findByRole("status")).toHaveTextContent("Customer link copied");
});
