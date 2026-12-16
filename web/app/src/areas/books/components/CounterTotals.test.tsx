import { useState } from "react";
import { act, fireEvent, screen } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import { useAppState } from "../../../state/AppStateContext";
import { renderLive } from "../../../test/liveView";
import { counterDays } from "../counterDays";
import { CounterTotals } from "./CounterTotals";

const payment = { company: "US01", plant: "Main", currency: "USD", payment: "cash" } as const;
const sale = {
  id: "POT", issueDate: "2026-12-15", paid: "27.95", total: "27.95", taxAmount: "1.95", counterSale: payment,
};
const days = counterDays([
  sale, { ...sale, id: "Earlier", issueDate: "2026-12-14" },
  { ...sale, id: "Other company", counterSale: { ...payment, company: "US02" } },
  { ...sale, id: "Other location", counterSale: { ...payment, plant: "North" } },
  { ...sale, id: "Other currency", counterSale: { ...payment, currency: "ZAR" } },
]);

function Register() {
  const { setAuthUser } = useAppState();
  const [state, setState] = useState("ready");
  return <>
    {["ready", "failed", "busy"].map(s => <button key={s} onClick={() => setState(s)}>{s}</button>)}
    {["ops", "helper"].map(name => <button key={name} onClick={() =>
      setAuthUser({ email: name + "@bomcad.test", display_name: name })}>{name}</button>)}
    <CounterTotals days={days} busy={state === "busy"} failed={state === "failed"} refresh={vi.fn()} openDocument={vi.fn()} />
  </>;
}

const click = (name: string) => fireEvent.click(screen.getByRole("button", { name }));
const enter = (label: string, value: string) => fireEvent.change(screen.getByLabelText(label), { target: { value } });

afterEach(() => {
  vi.restoreAllMocks();
  localStorage.clear();
  sessionStorage.clear();
});

it("keeps the company in the heading when the drawer covers two days at the same shop", () => {
  const sameShop = days.filter(d => d.company === "US01" && d.plant === "Main" && d.currency === "USD");
  renderLive("garden", "smb_general", <CounterTotals days={sameShop} busy={false} failed={false}
    refresh={vi.fn()} openDocument={vi.fn()} />);
  click("Counter totals");
  expect(screen.getByText("garden Industrial · US01")).toBeInTheDocument();
  expect(screen.getAllByRole("option").map(o => o.textContent)).toEqual([
    "Dec 15, 2026 · Main · USD", "Dec 14, 2026 · Main · USD",
  ]);
});

it("keeps each cashier’s draft with the tenant, company, day, location and currency", () => {
  const first = renderLive("garden", "smb_general", <Register />);
  click("Counter totals");
  const select = (key: string) => enter("Day and location", key);
  const labels = screen.getAllByRole("option").map(o => o.textContent);
  expect(new Set(labels).size).toBe(days.length);
  expect(labels).toContain("Dec 15, 2026 · US02 · Main · USD");
  const current = days[0].key;
  enter("Opening cash", "100");
  enter("Cash taken out", "5");
  enter("Counted cash", "122.95");
  expect(screen.getByText("Cash matches")).toBeInTheDocument();
  expect(screen.getByText(/Draft saved in this browser/)).toBeInTheDocument();
  click("Close");
  click("Counter totals");
  expect(screen.getByLabelText("Cash taken out")).toHaveValue("5");
  for (const day of days.slice(1)) {
    select(day.key);
    expect(screen.getByLabelText("Opening cash")).toHaveValue("");
    expect(screen.getByLabelText("Counted cash")).toHaveValue("");
    enter("Opening cash", "20");
  }
  select(current);
  expect(screen.getByLabelText("Opening cash")).toHaveValue("100");
  click("helper");
  expect(screen.getByLabelText("Counted cash")).toHaveValue("");
  enter("Counted cash", "99");
  click("ops");
  expect(screen.getByLabelText("Counted cash")).toHaveValue("122.95");
  first.unmount();
  renderLive("nursery", "smb_general", <Register />);
  click("Counter totals");
  expect(screen.getByLabelText("Opening cash")).toHaveValue("");
  expect(screen.getByLabelText("Counted cash")).toHaveValue("");
});

it("withholds a match until a refresh succeeds and warns when a browser cannot save a count", () => {
  renderLive("garden", "smb_general", <Register />);
  click("Counter totals");
  vi.spyOn(Storage.prototype, "setItem").mockImplementation(() => { throw new Error("Storage full"); });
  enter("Opening cash", "100");
  enter("Counted cash", "127.95");
  expect(screen.getByText(/Couldn’t save this draft/)).toBeInTheDocument();
  expect(screen.queryByText(/Draft saved/)).toBeNull();
  for (const state of ["busy", "failed"]) {
    click(state);
    expect(screen.getByRole("button", { name: "Print count" })).toBeDisabled();
    expect(screen.queryByText("Cash matches")).toBeNull();
  }
  click("ready");
  expect(screen.getByLabelText("Counted cash")).toHaveValue("127.95");
  expect(screen.getByText("Cash matches")).toBeInTheDocument();
});

it("prints the selected drawer and its variance from the browser without including other receipts or controls", () => {
  renderLive("garden", "smb_general", <Register />);
  click("Counter totals");
  const sheet = () => {
    act(() => { window.dispatchEvent(new Event("beforeprint")); });
    const article = document.querySelector("article.count-paper")!;
    expect(article.querySelector("input, button, select, a")).toBeNull();
    const text = article.textContent;
    act(() => { window.dispatchEvent(new Event("afterprint")); });
    return text;
  };
  for (const day of days) {
    enter("Day and location", day.key);
    enter("Opening cash", "50");
    enter("Cash taken out", "5");
    enter("Counted cash", "72.80");
    const paper = sheet();
    expect(paper).toContain("garden Industrial");
    expect(paper).toContain("Company " + day.company + " · Location " + day.plant + " · " + day.currency);
    expect(paper).toContain(day.date.endsWith("14") ? "Dec 14, 2026" : "Dec 15, 2026");
    expect(paper).toMatch(/72.95.*72.80.*0.15 short/);
    expect(paper).toContain(day.entries[0].id);
    for (const other of days.filter(item => item !== day)) expect(paper).not.toContain(other.entries[0].id);
    expect(paper).not.toMatch(/Clear|Refresh|Print count|@bomcad/);
  }
  enter("Counted cash", "73");
  expect(sheet()).toContain("0.05 over");
  for (const state of ["busy", "failed"]) {
    click(state);
    expect(sheet()).not.toMatch(/over|Counted by|Expected cash/);
  }
});
