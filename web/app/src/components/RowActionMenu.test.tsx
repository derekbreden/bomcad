import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import { DrawerModal } from "./DrawerModal";
import { RowActionMenu } from "./RowActionMenu";

afterEach(cleanup);

it("dismisses the active menu and restores focus before closing a nested drawer", () => {
  const closeOrder = vi.fn();
  const closeItem = vi.fn();
  const choose = vi.fn();
  render(<DrawerModal open title="Order" onClose={closeOrder}>
    <DrawerModal open title="Item" onClose={closeItem}>
      <RowActionMenu menuLabel="Item actions" overflow={[
        {label: "Check stock", onClick: choose},
        {label: "Ship", onClick: choose, disabled: true},
        {label: "Receive", onClick: choose},
      ]} />
    </DrawerModal>
  </DrawerModal>);
  const trigger = screen.getByRole("button", { name: "Item actions" });
  fireEvent.keyDown(trigger, {key: "ArrowUp"});
  expect(screen.getByRole("menuitem", {name:"Receive"})).toHaveFocus();
  fireEvent.keyDown(document.activeElement!, {key:"ArrowUp"});
  expect(screen.getByRole("menuitem", {name:"Check stock"})).toHaveFocus();
  fireEvent.keyDown(document.activeElement!, {key:"Escape"});
  expect(trigger).toHaveFocus();
  expect(screen.queryByRole("menu")).toBeNull();
  expect(closeItem).not.toHaveBeenCalled();
  fireEvent.keyDown(trigger, {key:"Escape"});
  expect(closeItem).toHaveBeenCalledOnce();
  expect(closeOrder).not.toHaveBeenCalled();
  expect(choose).not.toHaveBeenCalled();
});
