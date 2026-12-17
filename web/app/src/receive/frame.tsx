import { createContext, useContext, type ReactNode } from "react";
import { DrawerModal } from "../components/DrawerModal";
import type { KeptWork } from "../kept/work";

export interface Company {
  code: string;
  name: string;
  currency: string;
}

/** What a receiver is given: the work that arrived, the files it refers to and the company it goes into. */
export interface ReceiverProps<Fields> {
  work: KeptWork<Fields>;
  files: File[];
  tenant: string;
  company: Company;
  /** Closes the drawer once the work is in. The receiver has already opened the screen where it lives. */
  finish: () => void;
}

interface Frame {
  title: string;
  subtitle: string;
  close: () => void;
  chooser: ReactNode;
}

export const FrameContext = createContext<Frame | undefined>(undefined);

export const withArticle = (noun: string) => (/^[aeiou]/i.test(noun) ? "an " : "a ") + noun;

/** The drawer a receiver shows the arriving work in, with its own actions beside Cancel. */
export function ReceiveFrame({ actions, busy = false, children }: { actions?: ReactNode; busy?: boolean; children?: ReactNode }) {
  const frame = useContext(FrameContext)!;
  const close = () => { if (!busy) frame.close(); };
  return <DrawerModal open onClose={close} title={frame.title} subtitle={frame.subtitle} testId="receive-work"
    footer={<>
      <button type="button" className="btn" disabled={busy} onClick={close}>{actions ? "Cancel" : "Close"}</button>
      {actions}
    </>}>
    {children}
    {frame.chooser}
  </DrawerModal>;
}
