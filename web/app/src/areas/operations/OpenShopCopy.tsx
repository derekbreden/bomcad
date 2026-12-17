import { FileUp } from "lucide-react";
import { readWorkInput, workFileTypes } from "../../kept/open";
import { keepOpened } from "../../kept/store";
import { useWorkDrop } from "../../kept/useKeptWork";
import { inBrowserSample } from "../../lib/browserSample";
import { useAppState } from "../../state/AppStateContext";
import { machiningCompany, machiningQuoteAddress, machiningQuotes } from "./machiningQuotes";
import "./SalesQuotes.css";

/** Opens a machining quote's shop copy or link into the sample machine shop, chosen or dropped. */
export function OpenShopCopy() {
  const { activeTenant } = useAppState();
  return inBrowserSample && activeTenant === machiningCompany.slug ? <ShopCopyOpener /> : null;
}

function ShopCopyOpener() {
  const { pushToast } = useAppState();
  const open = async (input: File | string) => {
    const incoming = await readWorkInput(input, [machiningQuotes]).catch(() => undefined);
    if (!incoming) {
      pushToast({ tone: "warn", title: "That isn’t a machining quote", detail: "Choose a quote’s shop copy or its link." });
      return;
    }
    const { work } = await keepOpened(incoming, [machiningQuotes]);
    window.history.replaceState(window.history.state, "", new URL(machiningQuoteAddress(work.draft.quote.id), window.location.href));
    window.location.reload();
  };
  useWorkDrop(input => void open(input));
  return <label className="btn sq-file">
    <FileUp size={14} /> Open shop copy
    <input type="file" accept={workFileTypes} aria-label="Open shop copy" onChange={event => {
      const file = event.currentTarget.files?.[0];
      event.currentTarget.value = "";
      if (file) void open(file);
    }} />
  </label>;
}
