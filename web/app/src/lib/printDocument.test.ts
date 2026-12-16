import { afterEach, expect, it, vi } from "vitest";
import { printDocument } from "./printDocument";

const html = "<!doctype html><title>Estimate Q1</title><p>Prepared for Maple Bend Workshop</p>";
const name = "Maple Bend Workshop - Q1";
const originalTitle = document.title;

function mockFramePrint(print: (frame: Window) => void) {
  const append = document.body.appendChild.bind(document.body);
  vi.spyOn(document.body, "appendChild").mockImplementationOnce(child => {
    const attached = append(child);
    const frame = (child as HTMLIFrameElement).contentWindow!;
    vi.spyOn(frame, "focus").mockImplementation(() => {});
    vi.spyOn(frame, "print").mockImplementation(() => print(frame));
    return attached;
  });
}

afterEach(() => {
  vi.restoreAllMocks();
  vi.useRealTimers();
  document.querySelectorAll("iframe").forEach(frame => frame.remove());
  document.title = originalTitle;
});

it("suggests the copy's name during frame printing with popups blocked", () => {
  vi.useFakeTimers();
  document.title = "Bomcad";
  const open = vi.spyOn(window, "open").mockReturnValue(null);
  const printed = vi.fn();
  mockFramePrint(frame => printed(document.title, frame.document.title, frame.document.body.textContent));

  expect(printDocument(html, name)).toBe(true);
  expect(printed).toHaveBeenCalledWith(name, "Estimate Q1", "Prepared for Maple Bend Workshop");
  expect(document.title).toBe("Bomcad");
  expect(open).not.toHaveBeenCalled();
  vi.runAllTimers();
  expect(document.querySelector("iframe")).toBeNull();
});

it("restores the tab title when printing needs the separate window", () => {
  document.title = "Bomcad";
  const popup = document.body.appendChild(document.createElement("iframe")).contentWindow!;
  vi.spyOn(window, "open").mockReturnValue(popup);
  vi.spyOn(popup, "focus").mockImplementation(() => {});
  const printed = vi.fn();
  vi.spyOn(popup, "print").mockImplementation(() => printed(document.title, popup.document.title));
  mockFramePrint(() => { throw new Error("Frame cannot print"); });

  expect(printDocument(html, name)).toBe(true);
  expect(printed).toHaveBeenCalledWith("Bomcad", name);
  expect(document.title).toBe("Bomcad");
});
