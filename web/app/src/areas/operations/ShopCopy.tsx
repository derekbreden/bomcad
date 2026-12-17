import { useState } from "react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { Download } from "lucide-react";
import { workLink } from "../../kept/link";
import { saveFile } from "../../kept/save";
import { OpenInWorkspace } from "../../kept/OpenInWorkspace";
import { ShareWork } from "../../kept/ShareWork";
import { useAppState } from "../../state/AppStateContext";
import { keepMachiningQuote } from "./keepMachiningQuotes";
import { machiningQuotes } from "./machiningQuotes";

/**
 * The shop's own copy of a machining quote, with its costs: the PDF that opens the quote again,
 * its link for someone else in the shop and its code. It is made from the quote as it stands now.
 */
export function ShopCopy({ quote, status, review }: { quote: string; status: string; review?: number }) {
  const client = useQueryClient();
  const { pushToast } = useAppState();
  const [codeOpen, setCodeOpen] = useState(false);
  const [making, setMaking] = useState(false);
  const kept = useQuery({
    queryKey: ["shop-copy", quote, status, review],
    queryFn: async () => {
      const work = await keepMachiningQuote(client, quote);
      if (!work) throw new Error("This quote isn’t in the machine shop.");
      return { work, link: await workLink(machiningQuotes, work) };
    },
    staleTime: Infinity, gcTime: 0, retry: false,
  });
  const download = async () => {
    if (!kept.data) return;
    setMaking(true);
    try {
      const { shopCopyPdf } = await import("./shopCopyPdf");
      const { blob, filename } = await shopCopyPdf(kept.data.work, kept.data.link);
      await saveFile(blob, filename);
    } catch {
      pushToast({ tone: "warn", title: "The shop copy couldn’t be made", detail: "Try again in a moment." });
    } finally {
      setMaking(false);
    }
  };
  if (kept.isError) return null;
  return <>
    <div className="drawer-actions-row">
      <button type="button" className="btn" disabled={!kept.data || making} onClick={() => void download()}>
        <Download size={14} /> {making ? "Preparing shop copy…" : "Shop copy"}
      </button>
      <ShareWork link={kept.data?.link} title={"Quote " + quote} subtitle="Shop copy with costs" noun="quote"
        codeOpen={codeOpen} onCodeOpen={setCodeOpen} />
    </div>
    {kept.data && <OpenInWorkspace kind={machiningQuotes} work={kept.data.work} />}
  </>;
}
