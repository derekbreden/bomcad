import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { MailingLabels } from "./MailingLabels";

const addresses = [
  { name: "Maria Alvarez", street: "12 Oak Street", city: "Springfield", state: "IL", postalCode: "62704" },
  { name: "John Smith", street: "48 Elm Avenue", city: "Allston", state: "MA", postalCode: "2134" },
  { name: "Cargill Grain Elevator", city: "York", state: "NE" },
];

const made: Blob[] = [];

beforeEach(() => {
  made.length = 0;
  localStorage.removeItem("bomcad.labels.sheet");
  vi.stubGlobal("URL", Object.assign(URL, {
    createObjectURL: (blob: Blob) => { made.push(blob); return `blob:labels-${made.length}`; },
    revokeObjectURL: () => undefined,
  }));
});

afterEach(() => {
  cleanup();
  vi.unstubAllGlobals();
});

function contents(blob: Blob): Promise<string> {
  return new Promise(resolve => {
    const reader = new FileReader();
    reader.onload = () => resolve(String(reader.result));
    reader.readAsBinaryString(blob);
  });
}

it("starts on a partly used sheet, remembers the label stock and names who has no address", async () => {
  render(<MailingLabels addresses={addresses} onClose={() => undefined} />);
  expect(screen.getByText("2 labels · 1 sheet")).toBeTruthy();
  expect(screen.getByRole("button", { name: "Label 2 · John Smith" }).getAttribute("aria-pressed")).toBe("false");
  fireEvent.click(screen.getByRole("button", { name: "Label 30" }));
  expect(screen.getByText("2 labels · 2 sheets")).toBeTruthy();
  expect(screen.getByRole("button", { name: "Label 30 · Maria Alvarez" }).getAttribute("aria-pressed")).toBe("true");
  expect(screen.getByRole("button", { name: "Label 29" }).hasAttribute("data-used")).toBe(true);
  fireEvent.change(screen.getByRole("combobox", { name: "Label sheet" }), { target: { value: "5161" } });
  expect(screen.getAllByRole("button", { name: /^Label \d+/ })).toHaveLength(20);
  expect(screen.getByRole("button", { name: "Label 1 · Maria Alvarez" }).getAttribute("aria-pressed")).toBe("true");
  expect(localStorage.getItem("bomcad.labels.sheet")).toBe("5161");
  expect(screen.getByText("No mailing address (1)")).toBeTruthy();
  expect(screen.getByText("Cargill Grain Elevator")).toBeTruthy();
});

it("makes a Letter PDF that asks to print at actual size", async () => {
  render(<MailingLabels addresses={addresses} onClose={() => undefined} />);
  const link = await screen.findByRole("link", { name: "Download PDF" }, { timeout: 15000 });
  expect(link.getAttribute("download")).toBe("Mailing labels (Avery 5160).pdf");
  await waitFor(() => expect(made).toHaveLength(1));
  const pdf = await contents(made[0]);
  expect(pdf.startsWith("%PDF-")).toBe(true);
  expect(pdf).toMatch(/\/PrintScaling \/None/);
  expect(pdf).toMatch(/\/MediaBox \[0 0 612 792\]/);
  expect(pdf).toMatch(/\/Count 1\b/);
}, 30000);
