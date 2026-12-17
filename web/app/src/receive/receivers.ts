import { lazy, type ComponentType, type LazyExoticComponent } from "react";
import { plates } from "../areas/engineering/plate/plateWork";
import { followUps } from "../areas/issues/followUpWork";
import { purchaseDecisions } from "../areas/issues/purchaseWork";
import { estimates, invoices } from "../areas/operations/guest/guestSalesRecord";
import type { WorkKind } from "../kept/work";
import type { ReceiverProps } from "./frame";

type Receiver = LazyExoticComponent<ComponentType<ReceiverProps<never>>>;

/** Every kind of kept work a workspace can be handed. */
export const arrivingKinds: readonly WorkKind<unknown>[] = [estimates, invoices, plates, purchaseDecisions, followUps];

const sales = lazy(() => import("../areas/books/SalesReceiver").then(module => ({ default: module.SalesReceiver })));

/**
 * What brings each kind of work in, by the kind's name. A kind with no receiver here still
 * arrives: the person sees what they brought and where it will go, and it waits on this computer.
 */
export const receivers: Partial<Record<string, Receiver>> = {
  estimate: sales,
  invoice: sales,
  plate: lazy(() => import("../areas/engineering/plate/PlateReceiver").then(module => ({ default: module.PlateReceiver }))),
  "purchase-decision": lazy(() => import("../areas/issues/PurchaseReceiver").then(module => ({ default: module.PurchaseReceiver }))),
  "follow-up": lazy(() => import("../areas/issues/FollowUpReceiver").then(module => ({ default: module.FollowUpReceiver }))),
};
