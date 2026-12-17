import { fireEvent, render, screen } from "@testing-library/react";
import { expect, it, vi } from "vitest";
import { CrewField } from "./CrewField";

it("submits a scheduled crew or a new crew the dispatcher enters", () => {
  const onChange = vi.fn();
  render(<form aria-label="Visit">
    <CrewField crews={["North crew", "South crew"]} initial="North crew" onChange={onChange} />
  </form>);
  const form = screen.getByRole<HTMLFormElement>("form", { name: "Visit" });
  const savedCrew = () => new FormData(form).get("crew");
  const choices = () => screen.getByRole("combobox", { name: "Assigned to" });
  expect(savedCrew()).toBe("North crew");
  fireEvent.change(choices(), { target: { value: "South crew" } });
  expect(savedCrew()).toBe("South crew");
  fireEvent.click(screen.getByRole("button", { name: "Enter a different crew" }));
  fireEvent.change(screen.getByRole("textbox", { name: "Assigned to" }), { target: { value: "Weekend crew" } });
  expect(savedCrew()).toBe("Weekend crew");
  expect(onChange).toHaveBeenLastCalledWith("Weekend crew");
  fireEvent.click(screen.getByRole("button", { name: "Choose a scheduled crew" }));
  expect(choices()).toHaveValue("");
  expect(savedCrew()).toBe("");
  expect(onChange).toHaveBeenLastCalledWith("");
});

it("shows a known alias once and submits the existing assignment until the dispatcher changes it", () => {
  render(<form aria-label="Visit">
    <CrewField crews={["CREW-NORTH", "North crew", "South crew", "CREW-UNKNOWN"]}
      crewKeys={new Map([["CREW-NORTH", "North crew"]])} initial="CREW-NORTH" />
  </form>);
  const form = screen.getByRole<HTMLFormElement>("form", { name: "Visit" });
  const savedCrew = () => new FormData(form).get("crew");
  const choice = screen.getByRole("combobox", { name: "Assigned to" });
  expect(screen.getAllByRole("option", { name: "North crew" })).toHaveLength(1);
  expect(screen.queryByRole("option", { name: "CREW-NORTH" })).toBeNull();
  expect(screen.getByRole("option", { name: "CREW-UNKNOWN" })).toHaveValue("CREW-UNKNOWN");
  expect(savedCrew()).toBe("CREW-NORTH");
  fireEvent.change(choice, { target: { value: "South crew" } });
  expect(savedCrew()).toBe("South crew");
  fireEvent.change(choice, { target: { value: "CREW-NORTH" } });
  expect(savedCrew()).toBe("CREW-NORTH");
  fireEvent.click(screen.getByRole("button", { name: "Enter a different crew" }));
  fireEvent.change(screen.getByRole("textbox", { name: "Assigned to" }), { target: { value: "CREW-NORTH-RELIEF" } });
  expect(savedCrew()).toBe("CREW-NORTH-RELIEF");
});

it("keeps similar spellings separate when the workspace supplies no alias", () => {
  render(<CrewField crews={["CREW-NORTH", "North crew", "CREW-NORTH-RELIEF"]} initial="CREW-NORTH-RELIEF" />);
  expect(screen.getByRole("option", { name: "CREW-NORTH" })).toHaveValue("CREW-NORTH");
  expect(screen.getByRole("option", { name: "North crew" })).toHaveValue("North crew");
  expect(screen.getByRole("combobox", { name: "Assigned to" })).toHaveValue("CREW-NORTH-RELIEF");
});
