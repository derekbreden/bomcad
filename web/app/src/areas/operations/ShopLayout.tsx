import { useEffect, useRef, useState } from "react";
import { createPortal, flushSync } from "react-dom";
import { useQuery } from "@tanstack/react-query";
import { Box, Download, Printer, X } from "lucide-react";
import { BomcadViewer3D } from "../../components/BomcadViewer3D";
import { triggerBlobDownload } from "../../lib/format";
import { useAppState } from "../../state/AppStateContext";
import { PlateLink } from "../engineering/plate/PlateFiles";
import { dimension } from "../engineering/ModelSpacing";
import { reviewForStudy, useStudyDecision } from "../issues/StudyReview";
import { approvedLayout, reproduceLayout, type Approval, type DrawingApproval, type BenchOrder } from "./benchApproval";
import { BenchDrawing } from "./BenchDrawing";
import "./shopLayout.css";

async function verifyApproval(build: BenchOrder, approval: DrawingApproval) {
  const { study } = build;
  const detail = await reviewForStudy(study.tenant, { ...study, ticketId: approval.key });
  const latest = approvedLayout(study.tenant, study.company, build, detail?.issue);
  if (!latest || latest.key !== approval.key || latest.at !== approval.at || latest.by !== approval.by) {
    throw Error("The engineering decision changed. Reopen this order to check the revision.");
  }
}

function ShopDialog({ build, approval, close }: { build: BenchOrder; approval: Approval; close: () => void }) {
  const { study, order } = build;
  const { layout, key } = approval;
  const dialog = useRef<HTMLDialogElement>(null);
  const [view, setView] = useState<"approved" | "original" | "drawing">("approved");
  const [error, setError] = useState("");
  const [checking, setChecking] = useState(false);
  const [printing, setPrinting] = useState(false);
  const result = useQuery({
    queryKey: ["shop-layout", study.tenant, study.company, order.id, key, approval.at, layout.resultDigest],
    queryFn: async ({ signal }) => {
      const model = await reproduceLayout(study, layout, signal);
      await verifyApproval(build, approval);
      return model;
    },
    retry: false, gcTime: 0, staleTime: Infinity,
  });
  useEffect(() => {
    const el = dialog.current!;
    el.showModal();
    const clear = () => setPrinting(false);
    window.addEventListener("afterprint", clear);
    return () => { el.close(); window.removeEventListener("afterprint", clear); };
  }, []);

  const model = !result.error && !error && result.data;
  const original = view === "original";
  const takeCopy = async (print: boolean) => {
    if (checking || !model || original) return;
    setChecking(true);
    try {
      await verifyApproval(build, approval);
      if (!dialog.current?.open) return;
      if (print) {
        flushSync(() => setPrinting(true));
        window.print();
      } else {
        const filename = [study.partId, "Rev-" + study.toRevision, key].join("-").replace(/[^a-zA-Z0-9._-]/g, "_");
        triggerBlobDownload(new Blob([model.preview], { type: "application/octet-stream" }), filename + ".mesh");
      }
    } catch {
      setError("Approval could not be confirmed. Reopen this order to check the engineering decision.");
    } finally {
      setChecking(false);
    }
  };
  return createPortal(<>
    <dialog ref={dialog} className="shop-dialog" aria-labelledby="shop-title" onCancel={close}
      onKeyDown={event => {
        if (event.key === "Escape") {
          event.preventDefault();
          event.stopPropagation();
          close();
        }
        if ((event.metaKey || event.ctrlKey) && event.key.toLowerCase() === "p") {
          event.preventDefault();
          void takeCopy(true);
        }
      }}>
      <header>
        <div>
          <h2 id="shop-title">{study.partName}</h2>
          <span>{study.partId} · {build.jobId || order.id} · {key}</span>
        </div>
        <button type="button" className="icon-btn" aria-label="Close layout" onClick={close}><X size={18}/></button>
      </header>
      {model ? <>
        <div className="shop-views" role="group" aria-label="Layout view">
          <button className="btn" type="button" aria-pressed={view === "approved"} onClick={() => setView("approved")}>
            Approved Rev {study.toRevision}
          </button>
          <button className="btn" type="button" aria-pressed={original} onClick={() => setView("original")}>
            Original Rev {study.fromRevision || "—"}
          </button>
          <button className="btn" type="button" aria-pressed={view === "drawing"} onClick={() => setView("drawing")}>
            Shop drawing
          </button>
        </div>
        <div className="shop-stage">
          {view === "drawing" ? <BenchDrawing build={build} approval={approval} preview={model.preview} original={model.original}/> :
            <div className="shop-preview">
              <BomcadViewer3D bytes={original ? model.original : model.preview} fileName="layout.mesh"
                hideBuiltinToolbar height="min(42vh, 410px)" />
              <div className="shop-caption" aria-live="polite">
                {original ? <><b>Original Rev {study.fromRevision || "—"} · Reference only</b>
                  <span>Use revision {study.toRevision} for this build.</span></> :
                  <><b>Rev {study.toRevision} · {layout.pair ? "Two cores" : layout.moving} · {dimension(layout.gap)}</b>
                    <span>{layout.pair ? "Housing walls" : "Measured against " + layout.fixed} · Approved by {approval.by} on {key}</span></>}
              </div>
            </div>}
        </div>
        <footer>
          {original ? <button type="button" className="btn btn-primary" onClick={() => setView("approved")}>
            Back to approved layout</button> : <>
            <button type="button" className="btn" disabled={checking} onClick={() => void takeCopy(false)}>
              <Download size={14}/> Save model
            </button>
            <button type="button" className="btn btn-primary" disabled={checking} onClick={() => void takeCopy(true)}>
              <Printer size={14}/> Print shop copy
            </button>
          </>}
        </footer>
      </> : error || result.error ? <p className="shop-stop" role="alert">
          {error || result.error?.message} No shop copy issued.
        </p> : <p role="status">Checking the ticket and measuring the reviewed model…</p>}
    </dialog>
    {model && printing && <div className="shop-print"><BenchDrawing build={build} approval={approval} preview={model.preview} original={model.original}/></div>}
  </>, document.body);
}

function ReviewedLayout({ build }: { build: BenchOrder }) {
  const { activeTenant, activeCompany } = useAppState();
  const decision = useStudyDecision(activeTenant, build.study);
  const approval = approvedLayout(activeTenant, activeCompany, build, decision.data?.issue);
  const [open, setOpen] = useState(false);
  if (decision.isPending) return <p role="status">Checking engineering approval…</p>;
  if (!approval || decision.error) return <p className="shop-stop">
    Layout withheld. Check the ticket for approval of revision {build.study.toRevision} and this batch.
  </p>;
  if (approval.kind === "plate") {
    const { study, jobId, order } = build;
    return <div className="shop-link">
      <PlateLink plate={approval.plate} label="Open approved plate" job={{
        qty: study.quantity, label: [jobId ?? order.id, "Assembly " + study.partId + " Rev " + study.toRevision,
          study.evidence?.proposedPart].join(" · "),
        approval: "Approved by " + approval.by + " · " + approval.key,
        verify: () => verifyApproval(build, approval),
      }}/>
      <span>{approval.plate.name} · Rev {approval.plate.revision} · {approval.key}</span>
    </div>;
  }
  return <div className="shop-link">
    <button type="button" className="btn" aria-haspopup="dialog" onClick={() => setOpen(true)}>
      <Box size={15}/> Open approved layout
    </button>
    <span>Rev {build.study.toRevision} · {approval.key}</span>
    {open && <ShopDialog build={build} approval={approval} close={() => { setOpen(false); void decision.refetch(); }}/>}
  </div>;
}

export function ShopLayout(build: BenchOrder) {
  if (!build.study.evidence?.layout && !build.study.evidence?.plate) return build.study.evidence?.measurement
    ? <p className="shop-stop">This review has a measurement but no reproducible layout.</p> : null;
  return <ReviewedLayout key={build.order.id} build={build}/>;
}
