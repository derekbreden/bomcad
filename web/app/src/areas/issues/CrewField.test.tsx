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
