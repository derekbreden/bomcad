import { useState } from "react";
import { fireEvent, screen } from "@testing-library/react";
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

it("keeps each cashier’s draft with the tenant, company, day, location and currency", () => {
  const first = renderLive("garden", "smb_general", <Register />);
  click("Counter totals");
  const select = (key: string) => enter("Day and location", key);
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
