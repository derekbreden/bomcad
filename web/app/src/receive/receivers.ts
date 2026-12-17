import { lazy, type ComponentType, type LazyExoticComponent } from "react";
import type { WorkKind } from "../kept/work";
import type { Arrival } from "./arrival";
import type { ReceiverProps } from "./frame";

type Receiver = LazyExoticComponent<ComponentType<ReceiverProps<never>>>;

const declared = Object.values(import.meta.glob<Arrival | Arrival[]>("../**/*.arrival.ts", { eager: true, import: "default" })).flat();

/** Every kind of kept work a workspace can be handed, as each arena's `*.arrival.ts` declares it. */
export const arrivingKinds: readonly WorkKind<unknown>[] = declared.map(arrival => arrival.kind);

/**
 * What brings each kind of work in, by the kind's name. A kind declared without one still arrives:
 * the person sees what they brought and where it will go, and it waits on this computer.
 */
export const receivers: Partial<Record<string, Receiver>> = Object.fromEntries(declared.flatMap(({ kind, receiver }) =>
  receiver ? [[kind.name, lazy(async () => ({ default: await receiver() }))]] : []));
