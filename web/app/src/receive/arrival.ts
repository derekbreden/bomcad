import type { FunctionComponent } from "react";
import type { WorkKind } from "../kept/work";
import type { ReceiverProps } from "./frame";

/** How one kind of kept work arrives in a workspace: the kind, and what brings it in once something does. */
export interface Arrival {
  kind: WorkKind<unknown>;
  receiver?: () => Promise<FunctionComponent<ReceiverProps<never>>>;
}

/**
 * Declares a kind a workspace can be handed, as the default export of a module named
 * `<name>.arrival.ts` beside the arena the work lands in. Without a receiver the work still
 * arrives: the person sees it and where it will go, and it waits on that computer until one is
 * declared here.
 */
export function declareArrival<Fields>(
  kind: WorkKind<Fields>,
  receiver?: () => Promise<FunctionComponent<ReceiverProps<Fields>>>,
): Arrival {
  return { kind, receiver };
}
