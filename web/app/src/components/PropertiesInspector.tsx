/**
 * Always-On, Screenshot-Legible Right-Side Properties Inspector
 *
 * Non-negotiable product invariant:
 * - ZERO "Ask your agent…", ZERO "Copy Pick" prompt builders, ZERO chat drawers,
 *   ZERO LLM API key inputs, ZERO in-app "Revision requests" prompt forms.
 * - Renders crisp, high-contrast structured metadata (Record ID, Kind/Area, Status Badge,
 *   Financial/Physical/3D/CNC/Lot/Verification properties, live SAP HANA column lineage,
 *   and Canonical Deep-Link Route) so one full-window screenshot provides complete context
 *   to external harnesses.
 */

import { useEffect, useMemo, useState } from "react";
import { useQuery } from "@tanstack/react-query";
import {
  Check,
  ChevronDown,
  ChevronRight,
  Copy,
  Database,
  Link as LinkIcon,
  SlidersHorizontal,
  X,
} from "lucide-react";
import { bomcadApi, type HanaLineageResponse } from "../api/client";
import { getDestinationDisplayLabel } from "../lib/profiles";
import { useAppState } from "../state/AppStateContext";
import { DESTINATIONS, type InspectedRecord, type StatusTone } from "../types/domain";

function badgeClass(tone: StatusTone): string {
  switch (tone) {
    case "green":
      return "badge badge-green";
    case "red":
      return "badge badge-red";
    case "orange":
      return "badge badge-orange";
    case "amber":
      return "badge badge-amber";
    case "blue":
      return "badge badge-blue";
    case "teal":
      return "badge badge-teal";
    default:
      return "badge badge-neutral";
  }
}

interface RawLineageSubRecord {
  sap_table?: string;
  sap_key?: string;
  mandt?: string;
  pii_masked?: boolean;
  scaling_note?: string | null;
  raw_columns?: Record<string, unknown>;
  zz_extensions?: Record<string, string>;
}

interface NormalizedLineageView {
  sourceTables: string[];
  sapKey: string;
  mandt?: string;
  piiMasked?: boolean;
  scalingNote?: string;
  zzExtensions: Record<string, string>;
  rawColumns: Array<{ table?: string; key: string; value: string }>;
  rawColumnCount: number;
  isLiveApi: boolean;
}

function resolveHanaLineageTarget(
  inspected: InspectedRecord | null,
  hanaActive: boolean,
): { entity: string; id: string } | null {
  if (!inspected) return null;
  if (inspected.hanaLineageRef?.entity && inspected.hanaLineageRef?.id) {
    return {
      entity: inspected.hanaLineageRef.entity.trim(),
      id: inspected.hanaLineageRef.id.trim(),
    };
  }
  if (!hanaActive) return null;

  const rawId = inspected.id.trim();
  if (!rawId) return null;

  const kind = inspected.kind.toLowerCase();
  let entity = "*";
  let id = rawId;

  if (
    kind.includes("material") ||
    kind.includes("part") ||
    kind.includes("item") ||
    kind.includes("stock") ||
    kind.includes("batch") ||
    kind.includes("planned")
  ) {
    entity = "item";
  } else if (
    kind.includes("sales") ||
    kind.includes("return") ||
    kind.includes("delivery") ||
    kind.includes("credit")
  ) {
    entity = "sales_order";
  } else if (kind.includes("purchase") || kind.includes("po") || kind.includes("miro")) {
    entity = "purchase_order";
  } else if (kind.includes("work order") || kind.includes("production") || kind.includes("mes")) {
    entity = "work_order";
  } else if (
    kind.includes("customer") ||
    kind.includes("vendor") ||
    kind.includes("partner") ||
    kind.includes("bp")
  ) {
    entity = "business_partner";
  } else if (
    kind.includes("gl") ||
    kind.includes("account") ||
    kind.includes("journal") ||
    kind.includes("ledger") ||
    kind.includes("fbl") ||
    kind.includes("acdoca")
  ) {
    entity = "journal_entry";
    if (id.toUpperCase().startsWith("GL-")) {
      id = id.slice(3);
    }
  } else if (kind.includes("asset")) {
    entity = "fixed_asset";
  } else if (kind.includes("eco") || kind.includes("ecm") || kind.includes("change")) {
    entity = "eco";
  } else if (kind.includes("dms") || kind.includes("document") || kind.includes("drawing")) {
    entity = "dms_document";
  }

  return { entity, id };
}

function normalizeLiveLineageResponse(
  data: HanaLineageResponse | undefined,
): NormalizedLineageView | null {
  if (!data || typeof data !== "object") return null;

  const records = Array.isArray(data.records) ? (data.records as RawLineageSubRecord[]) : [];
  const primaryTable = typeof data.sap_table === "string" ? data.sap_table.trim() : "";

  const tableSet = new Set<string>();
  if (primaryTable) tableSet.add(primaryTable);
  for (const rec of records) {
    if (typeof rec.sap_table === "string" && rec.sap_table.trim()) {
      tableSet.add(rec.sap_table.trim());
    }
  }

  if (tableSet.size === 0) {
    return null;
  }

  const zzExtensions: Record<string, string> = {};
  if (data.zz_extensions && typeof data.zz_extensions === "object") {
    for (const [k, v] of Object.entries(data.zz_extensions)) {
      if (v !== undefined && v !== null && String(v).length > 0) {
        zzExtensions[k] = String(v);
      }
    }
  }
  for (const rec of records) {
    if (rec.zz_extensions && typeof rec.zz_extensions === "object") {
      for (const [k, v] of Object.entries(rec.zz_extensions)) {
        if (!(k in zzExtensions) && v !== undefined && v !== null && String(v).length > 0) {
          zzExtensions[k] = String(v);
        }
      }
    }
  }

  const rawColumns: Array<{ table?: string; key: string; value: string }> = [];
  const seenCols = new Set<string>();

  if (records.length > 0) {
    for (const rec of records) {
      const tbl = typeof rec.sap_table === "string" ? rec.sap_table.trim() : primaryTable;
      if (rec.raw_columns && typeof rec.raw_columns === "object") {
        for (const [col, val] of Object.entries(rec.raw_columns)) {
          const dedupeKey = `${tbl}.${col}`;
          if (seenCols.has(dedupeKey)) continue;
          seenCols.add(dedupeKey);
          rawColumns.push({
            table: records.length > 1 ? tbl : undefined,
            key: col,
            value: typeof val === "object" && val !== null ? JSON.stringify(val) : String(val ?? ""),
          });
        }
      }
    }
  } else if (data.raw_columns && typeof data.raw_columns === "object") {
    for (const [col, val] of Object.entries(data.raw_columns)) {
      rawColumns.push({
        key: col,
        value: typeof val === "object" && val !== null ? JSON.stringify(val) : String(val ?? ""),
      });
    }
  }

  const mandtRaw = typeof data.mandt === "string" ? data.mandt.trim() : "";
  const sapKey =
    typeof data.sap_key === "string" && data.sap_key.trim()
      ? data.sap_key.trim()
      : `${primaryTable || Array.from(tableSet)[0]}`;
  const scalingNote =
    typeof data.scaling_note === "string" && data.scaling_note.trim()
      ? data.scaling_note.trim()
      : undefined;

  return {
    sourceTables: Array.from(tableSet),
    sapKey,
    mandt: mandtRaw || undefined,
    piiMasked: typeof data.pii_masked === "boolean" ? data.pii_masked : undefined,
    scalingNote,
    zzExtensions,
    rawColumns,
    rawColumnCount: rawColumns.length,
    isLiveApi: true,
  };
}

export function PropertiesInspector() {
  const {
    inspected,
    inspectorOpen,
    setInspectorOpen,
    activeTenant,
    activeTenantObj,
    activeTenantProfile,
    area,
    destination,
    isLiveServerConnected,
    liveAuthenticated,
    hanaMeta,
    showAllWorkspaces,
  } = useAppState();
  const [copied, setCopied] = useState(false);
  const [rawColumnsExpanded, setRawColumnsExpanded] = useState(false);

  const lineageTarget = useMemo(
    () => resolveHanaLineageTarget(inspected, hanaMeta.active),
    [inspected, hanaMeta.active],
  );

  const shouldFetchLiveLineage =
    inspectorOpen &&
    liveAuthenticated &&
    Boolean(lineageTarget) &&
    (Boolean(inspected?.hanaLineageRef) || hanaMeta.active);

  const liveLineageQuery = useQuery({
    queryKey: [
      "hana-lineage",
      activeTenant,
      lineageTarget?.entity ?? "",
      lineageTarget?.id ?? "",
    ],
    queryFn: () =>
      bomcadApi.getHanaLineage(activeTenant, lineageTarget!.entity, lineageTarget!.id),
    enabled: shouldFetchLiveLineage,
    retry: false,
  });

  useEffect(() => {
    setRawColumnsExpanded(false);
  }, [inspected?.id, activeTenant]);

  const resolvedLineage = useMemo<NormalizedLineageView | null>(() => {
    if (isLiveServerConnected) {
      const liveParsed = normalizeLiveLineageResponse(liveLineageQuery.data);
      if (liveParsed) return liveParsed;

      // Only fall back to view-provided live lineage if HANA is genuinely active on this tenant
      // and the live `/hana/lineage` query finished without data (e.g. partial mock or unmatched ID).
      if (hanaMeta.active && !liveLineageQuery.isLoading && inspected?.sapLineage) {
        const s = inspected.sapLineage;
        return {
          sourceTables: [s.sourceTable],
          sapKey: s.sapKey,
          mandt: s.mandt,
          scalingNote: s.scalingNote,
          zzExtensions: s.zzExtensions ?? {},
          rawColumns: [],
          rawColumnCount: s.rawColumnCount ?? 0,
          isLiveApi: false,
        };
      }
      return null;
    }

    // Offline Studio Preview fallback
    if (inspected?.sapLineage) {
      const s = inspected.sapLineage;
      return {
        sourceTables: [s.sourceTable],
        sapKey: s.sapKey,
        mandt: s.mandt,
        scalingNote: s.scalingNote,
        zzExtensions: s.zzExtensions ?? {},
        rawColumns: [],
        rawColumnCount: s.rawColumnCount ?? 0,
        isLiveApi: false,
      };
    }
    return null;
  }, [
    hanaMeta.active,
    inspected?.sapLineage,
    isLiveServerConnected,
    liveLineageQuery.data,
    liveLineageQuery.isLoading,
  ]);

  if (!inspectorOpen) return null;

  const destMeta = DESTINATIONS.find((d) => d.id === destination);
  const viewLabel = destMeta
    ? getDestinationDisplayLabel(destMeta.id, destMeta.label, activeTenantProfile, isLiveServerConnected)
    : destination;
  const fallbackRoute = destMeta?.route
    ? destMeta.route.replace(/^\/+/, "")
    : `${area}/${destination.includes(".") ? destination.split(".")[1] : destination}`;
  const deepLink = inspected?.deepLink ?? `bomcad://${activeTenant}/${fallbackRoute}`;
  const companyDisplayName = activeTenantObj?.legal_name || activeTenant;
  const isCalmBooksOnly =
    (activeTenantProfile === "ag_farm" || activeTenantProfile === "local_service") &&
    !showAllWorkspaces;

  const handleCopyDeepLink = async () => {
    try {
      await navigator.clipboard.writeText(deepLink);
      setCopied(true);
      window.setTimeout(() => setCopied(false), 1600);
    } catch {
      // Clipboard API unavailable in restricted contexts.
    }
  };

  return (
    <aside
      className="inspector"
      aria-label="Properties Inspector"
      data-testid="properties-inspector"
    >
      <div className="inspector-header">
        <div className="inspector-eyebrow">
          <span style={{ display: "inline-flex", alignItems: "center", gap: 5 }}>
            <SlidersHorizontal size={12} style={{ flexShrink: 0 }} />
            <span>Properties Inspector</span>
          </span>
          <button
            type="button"
            className="btn btn-icon btn-ghost"
            onClick={() => setInspectorOpen(false)}
            aria-label="Close Properties Inspector"
            title="Hide Inspector (⌥⌘I)"
            style={{ width: 22, height: 22 }}
          >
            <X size={13} style={{ flexShrink: 0 }} />
          </button>
        </div>

        {inspected ? (
          <>
            <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: 8 }}>
              <span className="inspector-record-id" data-testid="inspector-record-id">
                {inspected.id}
              </span>
              <span className={badgeClass(inspected.status.tone)}>{inspected.status.label}</span>
            </div>
            <div className="inspector-title">{inspected.title}</div>
            <div
              style={{
                display: "flex",
                alignItems: "center",
                gap: 6,
                flexWrap: "wrap",
                fontSize: "var(--text-xs)",
                color: "var(--text-secondary)",
              }}
            >
              <span className="badge badge-teal" style={{ textTransform: "capitalize" }}>
                {inspected.area}
              </span>
              <span className="badge badge-neutral">{inspected.kind}</span>
              {inspected.version !== undefined && (
                <span className="mono" style={{ color: "var(--text-muted)" }}>
                  v{inspected.version}
                </span>
              )}
            </div>
          </>
        ) : (
          <>
            <div className="inspector-record-id">{companyDisplayName}</div>
            <div className="inspector-title">Select any record to inspect</div>
            <div style={{ fontSize: "var(--text-xs)", color: "var(--text-muted)" }}>
              {isCalmBooksOnly
                ? "Click any check, deposit, invoice, bill, or account row to inspect its journal lines, Schedule F category, and balance."
                : "Click any table row, 3D solid, planned order, bank feed line, check, remnant, or proposal to display exact IDs, GL accounts, dimensions, and verification status."}
            </div>
          </>
        )}
      </div>

      <div className="inspector-body">
        {inspected ? (
          <>
            {shouldFetchLiveLineage && liveLineageQuery.isLoading && !resolvedLineage && (
              <section
                className="inspector-sap-lineage"
                aria-label="Loading SAP Source Lineage"
                data-testid="inspector-sap-lineage-loading"
              >
                <div className="inspector-sap-lineage-title">
                  <span style={{ display: "inline-flex", alignItems: "center", gap: 5 }}>
                    <Database size={12} style={{ flexShrink: 0 }} />
                    <span>Loading SAP HANA Lineage…</span>
                  </span>
                </div>
              </section>
            )}

            {resolvedLineage && (
              <section
                className="inspector-sap-lineage"
                aria-label="SAP Source Lineage and Custom ZZ Extensions"
                data-testid="inspector-sap-lineage"
              >
                <div className="inspector-sap-lineage-title">
                  <span style={{ display: "inline-flex", alignItems: "center", gap: 5 }}>
                    <Database size={12} style={{ flexShrink: 0 }} />
                    <span>SAP Source Lineage & Custom ZZ_* Extensions</span>
                  </span>
                  <span style={{ display: "inline-flex", alignItems: "center", gap: 4 }}>
                    {resolvedLineage.mandt && (
                      <span className="badge badge-teal mono">MANDT {resolvedLineage.mandt}</span>
                    )}
                    {resolvedLineage.isLiveApi && resolvedLineage.piiMasked !== undefined && (
                      <span
                        className={`badge ${resolvedLineage.piiMasked ? "badge-green" : "badge-orange"}`}
                      >
                        {resolvedLineage.piiMasked ? "PII MASKED" : "PII LIVE"}
                      </span>
                    )}
                  </span>
                </div>
                <div className="inspector-kv">
                  <span className="inspector-k">
                    {resolvedLineage.sourceTables.length > 1 ? "Source Tables" : "Source Table"}
                  </span>
                  <span className="inspector-v mono num" style={{ fontWeight: 700 }}>
                    {resolvedLineage.sourceTables.join(" / ")}
                  </span>
                </div>
                <div className="inspector-kv">
                  <span className="inspector-k">SAP Key</span>
                  <span className="inspector-v mono num">{resolvedLineage.sapKey}</span>
                </div>
                {resolvedLineage.mandt && (
                  <div className="inspector-kv">
                    <span className="inspector-k">Client (MANDT)</span>
                    <span className="inspector-v mono num">{resolvedLineage.mandt}</span>
                  </div>
                )}
                {resolvedLineage.scalingNote && (
                  <div className="inspector-kv">
                    <span className="inspector-k">Scaling / FX Note</span>
                    <span
                      className="inspector-v mono num"
                      style={{ color: "var(--accent)", fontWeight: 650 }}
                    >
                      {resolvedLineage.scalingNote}
                    </span>
                  </div>
                )}
                {resolvedLineage.rawColumnCount > 0 && (
                  <div className="inspector-kv">
                    <span className="inspector-k">Raw Columns</span>
                    {resolvedLineage.rawColumns.length > 0 ? (
                      <button
                        type="button"
                        className="btn btn-ghost"
                        data-testid="inspector-raw-columns-toggle"
                        aria-expanded={rawColumnsExpanded}
                        onClick={() => setRawColumnsExpanded((v) => !v)}
                        style={{
                          justifyContent: "flex-end",
                          padding: "1px 4px",
                          fontSize: "var(--text-xs)",
                          color: "var(--accent)",
                        }}
                      >
                        {rawColumnsExpanded ? (
                          <ChevronDown size={12} style={{ flexShrink: 0 }} />
                        ) : (
                          <ChevronRight size={12} style={{ flexShrink: 0 }} />
                        )}
                        <span className="mono num">
                          {resolvedLineage.rawColumnCount} preserved
                        </span>
                      </button>
                    ) : (
                      <span className="inspector-v mono num">
                        {resolvedLineage.rawColumnCount} preserved
                      </span>
                    )}
                  </div>
                )}

                {rawColumnsExpanded && resolvedLineage.rawColumns.length > 0 && (
                  <div
                    className="inspector-zz-block"
                    data-testid="inspector-raw-columns"
                    style={{ maxHeight: 190, overflowY: "auto" }}
                  >
                    <div
                      style={{
                        fontSize: "var(--text-xs)",
                        fontWeight: 650,
                        color: "var(--text-muted)",
                        textTransform: "uppercase",
                        letterSpacing: "0.04em",
                      }}
                    >
                      Preserved SAP Raw Columns ({resolvedLineage.rawColumns.length})
                    </div>
                    {resolvedLineage.rawColumns.map((col, idx) => (
                      <div
                        className="inspector-zz-row"
                        key={`${col.table ?? "tbl"}-${col.key}-${idx}`}
                      >
                        <span className="inspector-zz-key">
                          {col.table ? `${col.table}.${col.key}` : col.key}
                        </span>
                        <span className="inspector-zz-val">{col.value || "—"}</span>
                      </div>
                    ))}
                  </div>
                )}

                {Object.keys(resolvedLineage.zzExtensions).length > 0 && (
                  <div className="inspector-zz-block" data-testid="inspector-zz-extensions">
                    <div
                      style={{
                        fontSize: "var(--text-xs)",
                        fontWeight: 650,
                        color: "var(--text-muted)",
                        textTransform: "uppercase",
                        letterSpacing: "0.04em",
                      }}
                    >
                      Custom ZZ_* Appends
                    </div>
                    {Object.entries(resolvedLineage.zzExtensions).map(([key, val]) => (
                      <div className="inspector-zz-row" key={key}>
                        <span className="inspector-zz-key">{key}</span>
                        <span className="inspector-zz-val">{val}</span>
                      </div>
                    ))}
                  </div>
                )}
              </section>
            )}
            {inspected.sections.map((section) => (
              <section className="inspector-section" key={section.title}>
                <div className="inspector-section-title">{section.title}</div>
                {section.items.map((prop) => (
                  <div className="inspector-kv" key={`${section.title}-${prop.label}`}>
                    <span className="inspector-k">{prop.label}</span>
                    <span
                      className={[
                        "inspector-v",
                        prop.mono ? "mono num" : "num",
                      ].join(" ")}
                      style={
                        prop.tone === "red"
                          ? { color: "var(--status-red)", fontWeight: 650 }
                          : prop.tone === "green"
                            ? { color: "var(--status-green)", fontWeight: 650 }
                            : prop.tone === "orange"
                              ? { color: "var(--status-orange)", fontWeight: 650 }
                              : undefined
                      }
                    >
                      {prop.value}
                    </span>
                  </div>
                ))}
              </section>
            ))}
          </>
        ) : (
          <section className="inspector-section">
            <div className="inspector-section-title">Active Workspace Context</div>
            <div className="inspector-kv">
              <span className="inspector-k">Company</span>
              <span className="inspector-v">{companyDisplayName}</span>
            </div>
            <div className="inspector-kv">
              <span className="inspector-k">Area</span>
              <span className="inspector-v" style={{ textTransform: "capitalize" }}>
                {area}
              </span>
            </div>
            <div className="inspector-kv">
              <span className="inspector-k">View</span>
              <span className="inspector-v">{viewLabel}</span>
            </div>
          </section>
        )}
      </div>

      {/* Canonical Deep-Link Route */}
      <div className="inspector-deeplink">
        <div
          style={{
            display: "flex",
            alignItems: "center",
            justifyContent: "space-between",
            fontSize: "var(--text-xs)",
            color: "var(--text-muted)",
            fontWeight: 600,
          }}
        >
          <span style={{ display: "inline-flex", alignItems: "center", gap: 4 }}>
            <LinkIcon size={11} style={{ flexShrink: 0 }} />
            <span>Canonical Deep-Link</span>
          </span>
          {inspected?.updatedAt && <span className="mono">{inspected.updatedAt}</span>}
        </div>
        <div className="deeplink-box">
          <code title={deepLink}>{deepLink}</code>
          <button
            type="button"
            className="btn btn-icon btn-ghost"
            onClick={handleCopyDeepLink}
            title="Copy canonical deep-link route"
            aria-label="Copy canonical deep-link route"
            style={{ width: 22, height: 22, flexShrink: 0 }}
          >
            {copied ? <Check size={12} /> : <Copy size={12} />}
          </button>
        </div>
      </div>
    </aside>
  );
}
