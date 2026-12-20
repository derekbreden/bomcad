import { fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import * as save from "../../../kept/save";
import { CustomerPdfActions } from "./CustomerPdfActions";

const file = new File(["customer copy"], "Pat Sample - Garage workshop - Rev 2.pdf", { type: "application/pdf" });

afterEach(() => {
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
});

it("shares the named PDF, leaves a cancellation alone and downloads cleanly with confirmation if sharing fails", async () => {
  const share = vi.fn().mockRejectedValueOnce(new DOMException("", "AbortError"))
    .mockRejectedValueOnce(new DOMException("", "NotAllowedError"));
  const canShare = vi.fn(() => true);
  const saveSpy = vi.spyOn(save, "saveFile").mockResolvedValue(true);
  vi.stubGlobal("navigator", { share, canShare });
  const onIssue = vi.fn();
  render(<CustomerPdfActions file={file} onIssue={onIssue} />);
  const send = screen.getByRole("button", { name: "Share PDF" });
  expect(canShare).toHaveBeenCalledWith({ files: [file] });
  fireEvent.click(send);
  expect(share).toHaveBeenCalledWith({ files: [file] });
  await Promise.resolve();
  expect(onIssue.mock.calls).toEqual([[""]]);
  expect(saveSpy).not.toHaveBeenCalled();
  fireEvent.click(send);
  await waitFor(() => expect(saveSpy).toHaveBeenCalledWith(file, file.name));
  expect(await screen.findByRole("button", { name: "PDF downloaded" })).toBeVisible();
  expect(onIssue).not.toHaveBeenCalledWith(expect.stringContaining("Couldn’t share"));
});

it("keeps Download PDF available when the device only shares links", () => {
  vi.stubGlobal("navigator", { share: vi.fn(), canShare: ({ files }: ShareData) => !files });
  render(<CustomerPdfActions file={file} onIssue={vi.fn()} />);
  expect(screen.queryByRole("button", { name: "Share PDF" })).not.toBeInTheDocument();
  expect(screen.getByRole("button", { name: "Download PDF" })).toBeEnabled();
});
