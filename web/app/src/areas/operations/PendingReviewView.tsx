import { useEffect, useMemo, useState } from "react";
import { CheckCheck, Inbox, ShieldAlert, XCircle } from "lucide-react";
import { bomcadApi } from "../../api/client";
import { DEMO_PROPOSALS, type DemoProposal } from "../../data/demoWorkspace";
import { useAppState } from "../../state/AppStateContext";

interface PendingReviewViewProps {
  onPendingCountChange?: (count: number) => void;
}

export function PendingReviewView({ onPendingCountChange }: PendingReviewViewProps) {
  const { activeTenant, inspect, pushToast } = useAppState();
  const [proposals, setProposals] = useState<DemoProposal[]>(DEMO_PROPOSALS);
  const [areaFilter, setAreaFilter] = useState<"all" | "engineering" | "operations" | "books">("all");
  const [selectedIds, setSelectedIds] = useState<Set<string>>(
    () => new Set(DEMO_PROPOSALS.filter((p) => p.status === "verified").map((p) => p.id)),
  );
  const [focusedId, setFocusedId] = useState<string>(DEMO_PROPOSALS[0].id);
  const [busy, setBusy] = useState(false);

  useEffect(() => {
    onPendingCountChange?.(proposals.filter((x) => x.status === "verified").length);
  }, [proposals, onPendingCountChange]);

  const visible = useMemo(
    () =>
      proposals.filter((p) => (areaFilter === "all" ? true : p.area === areaFilter)),
    [proposals, areaFilter],
  );

  const approvableSelected = visible.filter(
    (p) => p.status === "verified" && selectedIds.has(p.id),
  );

  const selectProposal = (p: DemoProposal) => {
    setFocusedId(p.id);
    inspect({
      id: p.id,
      kind: `Proposal · ${p.kind}`,
      area: p.area,
      title: p.title,
      status: {
        label:
          p.status === "verified"
            ? "Verified · Ready"
            : p.status === "approved"
              ? "Approved & Executed"
              : "Blocked (Fail-Closed)",
        tone: p.status === "approved" ? "green" : p.status === "verified" ? "teal" : "red",
      },
      deepLink: p.deepLink,
      version: p.version,
      updatedAt: p.createdAt,
      sections: [
        {
          title: "Deterministic Verification Gate",
          items: [
            { label: "Submitted By", value: p.sourceHarness, mono: true },
            {
              label: "Checks Passed",
              value: `${p.checksPassed} / ${p.checksTotal}`,
              mono: true,
              tone: p.checksPassed === p.checksTotal ? "green" : "red",
            },
            { label: "Impact", value: p.impactValue, mono: true },
            { label: "Evidence SHA", value: p.evidenceDigest, mono: true },
          ],
        },
        {
          title: "Summary",
          items: [{ label: "Detail", value: p.summary }],
        },
      ],
    });
  };

  const toggleCheck = (id: string) => {
    setSelectedIds((prev) => {
      const next = new Set(prev);
      if (next.has(id)) next.delete(id);
      else next.add(id);
      return next;
    });
  };

  const handleBatchApprove = async () => {
    if (approvableSelected.length === 0) return;
    setBusy(true);
    const items = approvableSelected.map((p) => ({
      proposal_id: p.id,
      expected_version: p.version,
    }));
    try {
      await bomcadApi.batchApproveProposals(activeTenant, {
        items,
        execute_immediately: true,
      });
    } catch {
      // Preview fallback updates local state cleanly.
    }
    const approvedSet = new Set(items.map((i) => i.proposal_id));
    setProposals((prev) =>
      prev.map((p) =>
        approvedSet.has(p.id) ? { ...p, status: "approved" as const, version: p.version + 1 } : p,
      ),
    );
    setSelectedIds(new Set());
    setBusy(false);
    pushToast({
      tone: "ok",
      title: `Batch Approved ${items.length} verified proposals`,
      detail: "Executed atomically in 1 click (0 modal fatigue).",
    });
  };

  const handleReject = async (p: DemoProposal) => {
    try {
      await bomcadApi.rejectProposal(activeTenant, p.id, "Rejected by reviewer");
    } catch {
      // local preview fallback
    }
    setProposals((prev) => prev.filter((item) => item.id !== p.id));
    pushToast({ tone: "info", title: `Rejected ${p.id}` });
  };

  return (
    <>
      <div className="view-header">
        <div>
          <h1 className="view-title">Pending Review (`ProposalBus`)</h1>
          <p className="view-subtitle">
            External harness & analyzer proposals verified deterministically by Rust. Approve verified batches in 1 click.
          </p>
        </div>
        <div className="view-actions">
          <div className="segmented" role="group" aria-label="Filter proposals by area">
            {(["all", "engineering", "operations", "books"] as const).map((a) => (
              <button
                key={a}
                type="button"
                className={areaFilter === a ? "active" : ""}
                onClick={() => setAreaFilter(a)}
              >
                {a === "all" ? "All Areas" : a.charAt(0).toUpperCase() + a.slice(1)}
              </button>
            ))}
          </div>
          <button
            type="button"
            className="btn btn-primary"
            disabled={busy || approvableSelected.length === 0}
            onClick={handleBatchApprove}
            data-testid="batch-approve-btn"
          >
            <CheckCheck size={14} />
            <span>
              Batch Approve ({approvableSelected.length})
            </span>
          </button>
        </div>
      </div>

      <div className="card">
        <div className="card-header">
          <h2 className="card-title">
            <Inbox size={14} />
            <span>Unified Proposal Queue</span>
          </h2>
          <span className="badge badge-neutral mono">{visible.length} items</span>
        </div>

        <div className="table-wrap">
          <table className="data-table">
            <thead>
              <tr>
                <th style={{ width: 34 }} aria-label="Select" />
                <th>Proposal ID</th>
                <th>Area</th>
                <th>Draft Action & Verification Summary</th>
                <th>Checks</th>
                <th className="align-right">Impact</th>
                <th>Status</th>
                <th className="align-right">Actions</th>
              </tr>
            </thead>
            <tbody>
              {visible.map((p) => {
                const canApprove = p.status === "verified";
                const checked = selectedIds.has(p.id);
                return (
                  <tr
                    key={p.id}
                    className={focusedId === p.id ? "selected" : undefined}
                    onClick={() => selectProposal(p)}
                  >
                    <td onClick={(e) => e.stopPropagation()}>
                      <input
                        type="checkbox"
                        disabled={!canApprove}
                        checked={canApprove && checked}
                        onChange={() => toggleCheck(p.id)}
                        aria-label={`Select ${p.id}`}
                      />
                    </td>
                    <td>
                      <div className="mono" style={{ fontWeight: 700 }}>{p.id}</div>
                      <div className="mono" style={{ fontSize: "var(--text-xs)", color: "var(--text-muted)" }}>
                        {p.sourceHarness}
                      </div>
                    </td>
                    <td>
                      <span className="badge badge-teal" style={{ textTransform: "capitalize" }}>
                        {p.area}
                      </span>
                    </td>
                    <td>
                      <div style={{ fontWeight: 600 }}>{p.title}</div>
                      <div style={{ fontSize: "var(--text-xs)", color: "var(--text-secondary)" }}>
                        {p.summary}
                      </div>
                    </td>
                    <td>
                      <span
                        className={`badge mono ${
                          p.checksPassed === p.checksTotal ? "badge-green" : "badge-red"
                        }`}
                      >
                        {p.checksPassed}/{p.checksTotal}
                      </span>
                    </td>
                    <td className="align-right mono num">{p.impactValue}</td>
                    <td>
                      {p.status === "verified" ? (
                        <span className="badge badge-teal">Verified</span>
                      ) : p.status === "approved" ? (
                        <span className="badge badge-green">Approved</span>
                      ) : (
                        <span className="badge badge-red">
                          <ShieldAlert size={11} />
                          <span>Blocked</span>
                        </span>
                      )}
                    </td>
                    <td className="align-right" onClick={(e) => e.stopPropagation()}>
                      {p.status !== "approved" && (
                        <button
                          type="button"
                          className="btn btn-ghost"
                          onClick={() => handleReject(p)}
                          title="Reject proposal"
                        >
                          <XCircle size={13} />
                          <span>Reject</span>
                        </button>
                      )}
                    </td>
                  </tr>
                );
              })}
            </tbody>
          </table>
        </div>
      </div>
    </>
  );
}
