import { useEffect, useState, type ReactNode } from "react";
import { createPortal, flushSync } from "react-dom";
import "./printSheet.css";

interface Props {
  className: string;
  children: () => ReactNode;
}

export function PrintSheet({ className, children }: Props) {
  const [printing, setPrinting] = useState(false);
  useEffect(() => {
    const start = () => flushSync(() => setPrinting(true));
    const finish = () => setPrinting(false);
    window.addEventListener("beforeprint", start);
    window.addEventListener("afterprint", finish);
    return () => {
      window.removeEventListener("beforeprint", start);
      window.removeEventListener("afterprint", finish);
    };
  }, []);
  if (!printing) return null;
  return createPortal(<article className={"print-sheet " + className}>{children()}</article>, document.body);
}
