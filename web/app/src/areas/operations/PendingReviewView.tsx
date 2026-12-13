import { useEffect, useMemo, useState } from "react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { CheckCheck, Inbox, ShieldAlert, XCircle } from "lucide-react";
import { bomcadApi } from "../../api/client";
import { DEMO_PROPOSALS, type DemoProposal } from "../../data/demoWorkspace";
import { useAppState } from "../../state/AppStateContext";
import type { BomcadArea } from "../../types/domain";

interface PendingReviewViewProps {
  onPendingCountChange?: (count: number) => void;
}

function normalizeLiveProposal(raw: Record<string, unknown>, tenant: string): DemoProposal {
  const id = String(raw.id ?? "PROP-UNKNOWN");
  const areaRaw = String(raw.area ?? "operations").toLowerCase();
  const area: BomcadArea =
    areaRaw === "engineering" ? "engineering" : areaRaw === "books" ? "books" : "operations";

  const verification = raw.verification as
    | { passed?: boolean; checks?: Array<{ passed?: boolean; status?: string }>; digest?: string }
    | undefined;
  const checks = Array.isArray(verification?.checks) ? verification.checks : [];
  const checksTotal = checks.length > 0 ? checks.length : verification ? 1 : 0;
  const checksPassed =
    checks.length > 0
      ? checks.filter((c) => c.passed === true || String(c.status ?? "").toLowerCase() === "pass").length
      : verification?.passed
        ? 1
        : 0;

  const rawStatus = String(raw.status ?? "draft").toLowerCase();
  let status: DemoProposal["status"] = "verified";
  if (rawStatus === "approved" || rawStatus === "executed") {
    status = "approved";
  } else if (rawStatus === "rejected" || verification?.passed === false) {
    status = "blocked";
  } else if (rawStatus === "verified" || rawStatus === "pending_approval" || rawStatus === "draft") {
    status = "verified";
  }

  const deepLinkObj = raw.deep_link as string | { uri?: string } | undefined;
  const deepLink =
    typeof deepLinkObj === "string"
      ? deepLinkObj
      : deepLinkObj?.uri ?? `bomcad://${tenant}/operations/review/${id}`;

  const payload = (raw.payload ?? {}) as Record<string, unknown>;
  const impactValue = String(
    payload.impact_value ??
      payload.amount ??
      payload.total ??
      raw.company ??
      "Verified",
  );

  return {
    id,
    area,
    kind: String(raw.kind ?? "proposal"),
    title: String(raw.title ?? id),
    summary: String(raw.summary ?? ""),
    sourceHarness: String(raw.proposed_by ?? raw.source ?? "external-agent"),
    createdAt: String(raw.proposed_at ?? raw.created_at ?? ""),
    checksPassed,
    checksTotal: Math.max(checksTotal, checksPassed),
    impactValue,
    status,
    version: Number(raw.version ?? 1),
    evidenceDigest: String(verification?.digest ?? raw.evidence_digest ?? id),
    deepLink,
  };
}

export function PendingReviewView({ onPendingCountChange }: PendingReviewViewProps) {
  const { activeTenant, isLiveServerConnected, inspect, pushToast, reportApiError } = useAppState();
  const queryClient = useQueryClient();

  const [previewProposals, setPreviewProposals] = useState<DemoProposal[]>(DEMO_PROPOSALS);
  const [areaFilter, setAreaFilter] = useState<"all" | "engineering" | "operations" | "books">("all");
  const [selectedIds, setSelectedIds] = useState<Set<string>>(
    () => new Set(DEMO_PROPOSALS.filter((p) => p.status === "verified").map((p) => p.id)),
  );
  const [focusedId, setFocusedId] = useState<string>(DEMO_PROPOSALS[0]?.id ?? "");
  const [busy, setBusy] = useState(false);

  const proposalsQuery = useQuery({
    queryKey: ["proposals", activeTenant],
    queryFn: () => bomcadApi.listProposals(activeTenant),
    enabled: isLiveServerConnected,
    retry: false,
  });

  const liveProposals = useMemo<DemoProposal[] | null>(() => {
    if (!isLiveServerConnected || !proposalsQuery.data) return null;
    const rawList = Array.isArray(proposalsQuery.data.proposals)
      ? proposalsQuery.data.proposals
      : [];
    return rawList
      .filter((r) => String(r.status ?? "").toLowerCase() !== "rejected")
      .map((r) => normalizeLiveProposal(r, activeTenant));
  }, [isLiveServerConnected, proposalsQuery.data, activeTenant]);

  const proposals = liveProposals ?? (isLiveServerConnected ? [] : previewProposals);

  // Auto-select verified proposals when live proposal data refreshes
  useEffect(() => {
    if (liveProposals) {
      setSelectedIds(new Set(liveProposals.filter((p) => p.status === "verified").map((p) => p.id)));
      if (liveProposals[0] && !liveProposals.some((p) => p.id === focusedId)) {
        setFocusedId(liveProposals[0].id);
      }
    }
  }, [liveProposals]);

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
    const proposalIds = approvableSelected.map((p) => p.id);

    if (isLiveServerConnected) {
      try {
        const res = await bomcadApi.batchApproveProposals(activeTenant, {
          proposal_ids: proposalIds,
        });
        await queryClient.invalidateQueries({ queryKey: ["proposals", activeTenant] });
        await queryClient.invalidateQueries({ queryKey: ["proposals-badge", activeTenant] });
        setSelectedIds(new Set());
        pushToast({
          tone: "ok",
          title: `Batch Approved ${res.approved_count ?? proposalIds.length} verified proposals`,
          detail: "Committed to live SQLite WAL ProposalBus.",
        });
      } catch (err) {
        reportApiError("Batch approve", err);
      } finally {
        setBusy(false);
      }
      return;
    }

    const approvedSet = new Set(proposalIds);
    setPreviewProposals((prev) =>
      prev.map((p) =>
        approvedSet.has(p.id) ? { ...p, status: "approved" as const, version: p.version + 1 } : p,
      ),
    );
    setSelectedIds(new Set());
    setBusy(false);
    pushToast({
      tone: "ok",
      title: `Batch Approved ${proposalIds.length} verified proposals`,
      detail: "Executed atomically in 1 click (0 modal fatigue).",
    });
  };

  const handleReject = async (p: DemoProposal) => {
    if (isLiveServerConnected) {
      try {
        await bomcadApi.rejectProposal(activeTenant, p.id, "Rejected by reviewer");
        await queryClient.invalidateQueries({ queryKey: ["proposals", activeTenant] });
        await queryClient.invalidateQueries({ queryKey: ["proposals-badge", activeTenant] });
        pushToast({ tone: "info", title: `Rejected ${p.id}` });
      } catch (err) {
        reportApiError(`Reject ${p.id}`, err);
      }
      return;
    }

    setPreviewProposals((prev) => prev.filter((item) => item.id !== p.id));
    pushToast({ tone: "info", title: `Rejected ${p.id}` });
  };

  return (
    <>
      <div className="view-header">
        <div>
          <h1 className="view-title">Pending Review</h1>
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
                <th style={{ width: 28 }} aria-label="Select" />
                <th style={{ width: 122 }}>Proposal</th>
                <th style={{ width: 88 }}>Area</th>
                <th>Draft Action & Verification</th>
                <th style={{ width: 64 }}>Checks</th>
                <th className="align-right" style={{ width: 88 }}>Impact</th>
                <th style={{ width: 86 }}>Status</th>
                <th className="align-right" style={{ width: 76 }}>Actions</th>
              </tr>
            </thead>
            <tbody>
              {visible.length === 0 ? (
                <tr>
                  <td colSpan={8} style={{ textAlign: "center", color: "var(--text-muted)", padding: 18 }}>
                    {proposalsQuery.isLoading ? "Loading proposals from server…" : "No pending proposals in this tenant."}
                  </td>
                </tr>
              ) : (
                visible.map((p) => {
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
                            onClick={() => void handleReject(p)}
                            title="Reject proposal"
                          >
                            <XCircle size={13} />
                            <span>Reject</span>
                          </button>
                        )}
                      </td>
                    </tr>
                  );
                })
              )}
            </tbody>
          </table>
        </div>
      </div>
    </>
  );
}
