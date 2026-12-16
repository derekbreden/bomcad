/**
 * Contextual Mercury-style Slide-Over Detail Drawer (`PropertiesInspector`).
 *
 * - Closed by default on all viewports; opens ONLY when the user selects a record (or toggles ⌥⌘I).
 * - Non-blocking right slide-over overlay (`Esc` or scrim click closes; zero shadow leak when closed).
 * - Zero in-app AI chat boxes, zero LLM API key inputs, zero idle "Canonical Deep-Link" boxes.
 * - Renders structured financial/engineering/operations properties, live SAP HANA lineage when active,
 *   and tucks technical deep-links behind a collapsed `<details>` toggle on non-Books workspaces.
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
  X,
} from "lucide-react";
import { bomcadApi, type HanaLineageResponse } from "../api/client";
import { getDestinationDisplayLabel } from "../lib/profiles";
import { useAppState } from "../state/AppStateContext";
import { DESTINATIONS, type InspectedRecord, type StatusTone } from "../types/domain";

function statusSignalClass(tone: StatusTone): string {
  switch (tone) {
    case "green":
      return "status-signal ok";
    case "red":
      return "status-signal err";
    case "orange":
    case "amber":
      return "status-signal warn";
    case "blue":
    case "teal":
      return "status-signal run";
    default:
      return "status-signal neutral";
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
      className="inspector detail-drawer open"
      aria-label="Properties Inspector"
      data-testid="properties-inspector"
    >
      <div className="drawer-head">
        <div style={{ minWidth: 0, flex: 1 }}>
          {inspected ? (
            <>
              <div className="drawer-kicker">
                <span className="mono" data-testid="inspector-record-id">
                  {inspected.id}
                </span>
                {inspected.status && (
                  <span className={statusSignalClass(inspected.status.tone)}>
                    <span className="dot" />
                    <span>{inspected.status.label}</span>
                  </span>
                )}
              </div>
              <h2 className="drawer-title">{inspected.title}</h2>
              <div
                style={{
                  display: "flex",
                  alignItems: "center",
                  gap: 8,
                  marginTop: 5,
                  fontSize: "var(--fs-xs)",
                  color: "var(--ink-muted)",
                }}
              >
                <span>{inspected.kind}</span>
                {inspected.subtitle && <span>· {inspected.subtitle}</span>}
                {inspected.version !== undefined && (
                  <span className="mono">· v{inspected.version}</span>
                )}
              </div>
            </>
          ) : (
            <>
              <div className="drawer-kicker">{companyDisplayName}</div>
              <h2 className="drawer-title">{viewLabel}</h2>
              <div style={{ marginTop: 4, fontSize: "var(--fs-sm)", color: "var(--ink-muted)" }}>
                {isCalmBooksOnly
                  ? "Select a check, deposit, invoice, bill, or account row to view its full details."
                  : "Select any row or record to inspect its full details and history."}
              </div>
            </>
          )}
        </div>

        <button
          type="button"
          className="icon-btn"
          onClick={() => setInspectorOpen(false)}
          aria-label="Close Properties Inspector"
          title="Close (Esc)"
        >
          <X size={15} />
        </button>
      </div>

      <div className="drawer-body">
        {inspected ? (
          <>
            {shouldFetchLiveLineage && liveLineageQuery.isLoading && !resolvedLineage && (
              <section
                className="inspector-sap-lineage"
                aria-label="Loading where this came from in SAP"
                data-testid="inspector-sap-lineage-loading"
              >
                <div className="inspector-sap-lineage-title">
                  <span style={{ display: "inline-flex", alignItems: "center", gap: 5 }}>
                    <Database size={12} />
                    <span>Loading where this came from in SAP…</span>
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
                    <Database size={12} />
                    <span>SAP Source Lineage &amp; Custom ZZ_* Extensions</span>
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
                <div className="kv-list">
                  <span className="kv-k">
                    {resolvedLineage.sourceTables.length > 1 ? "Source tables" : "Source table"}
                  </span>
                  <span className="kv-v mono num">{resolvedLineage.sourceTables.join(" / ")}</span>

                  <span className="kv-k">SAP key</span>
                  <span className="kv-v mono num">{resolvedLineage.sapKey}</span>

                  {resolvedLineage.mandt && (
                    <>
                      <span className="kv-k">Client (MANDT)</span>
                      <span className="kv-v mono num">{resolvedLineage.mandt}</span>
                    </>
                  )}

                  {resolvedLineage.scalingNote && (
                    <>
                      <span className="kv-k">Scaling / FX</span>
                      <span className="kv-v mono num" style={{ color: "var(--accent-ink)" }}>
                        {resolvedLineage.scalingNote}
                      </span>
                    </>
                  )}

                  {resolvedLineage.rawColumnCount > 0 && (
                    <>
                      <span className="kv-k">Raw columns</span>
                      {resolvedLineage.rawColumns.length > 0 ? (
                        <button
                          type="button"
                          className="btn-link"
                          data-testid="inspector-raw-columns-toggle"
                          aria-expanded={rawColumnsExpanded}
                          onClick={() => setRawColumnsExpanded((v) => !v)}
                          style={{ justifySelf: "end" }}
                        >
                          {rawColumnsExpanded ? (
                            <ChevronDown size={12} />
                          ) : (
                            <ChevronRight size={12} />
                          )}
                          <span className="mono num">
                            {resolvedLineage.rawColumnCount} preserved
                          </span>
                        </button>
                      ) : (
                        <span className="kv-v mono num">
                          {resolvedLineage.rawColumnCount} preserved
                        </span>
                      )}
                    </>
                  )}
                </div>

                {rawColumnsExpanded && resolvedLineage.rawColumns.length > 0 && (
                  <div
                    className="inspector-zz-block"
                    data-testid="inspector-raw-columns"
                    style={{ maxHeight: 190, overflowY: "auto" }}
                  >
                    <div className="drawer-section-title" style={{ marginBottom: 4 }}>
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
                    <div className="drawer-section-title" style={{ marginBottom: 4 }}>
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

            {inspected.sections.map((section, idx) => (
              <div key={section.title}>
                {idx > 0 && <hr className="drawer-divider" style={{ marginBottom: 14 }} />}
                <section className="inspector-section">
                  <div className="drawer-section-title">{section.title}</div>
                  <div className="kv-list">
                    {section.items.map((prop) => (
                      <div
                        key={`${section.title}-${prop.label}`}
                        style={{ display: "contents" }}
                      >
                        <span className="kv-k">{prop.label}</span>
                        <span
                          className={["kv-v", prop.mono ? "mono num" : "num"].join(" ")}
                          style={
                            prop.tone === "red"
                              ? { color: "var(--err-ink)", fontWeight: 550 }
                              : prop.tone === "green"
                                ? { color: "var(--ok-ink)", fontWeight: 550 }
                                : prop.tone === "orange" || prop.tone === "amber"
                                  ? { color: "var(--warn-ink)", fontWeight: 550 }
                                  : undefined
                          }
                        >
                          {prop.value}
                        </span>
                      </div>
                    ))}
                  </div>
                  {!!section.actions?.length && <div className="drawer-actions-row">
                    {section.actions.map(({ label, onClick }) =>
                      <button type="button" key={label} className="btn-link" onClick={onClick}>{label}</button>
                    )}
                  </div>}
                </section>
              </div>
            ))}

            {/* Technical deep-link tucked behind collapsed disclosure (never on Books-calm views) */}
            {!isCalmBooksOnly && (
              <details className="inspector-tech-details">
                <summary>
                  <LinkIcon size={12} />
                  <span>Technical details</span>
                </summary>
                <div className="deeplink-box" style={{ marginTop: 8 }}>
                  <code title={deepLink}>{deepLink}</code>
                  <button
                    type="button"
                    className="icon-btn"
                    onClick={handleCopyDeepLink}
                    title="Copy link"
                    aria-label="Copy link"
                    style={{ width: 22, height: 22 }}
                  >
                    {copied ? <Check size={12} /> : <Copy size={12} />}
                  </button>
                </div>
              </details>
            )}
          </>
        ) : (
          <section className="inspector-section">
            <div className="drawer-section-title">Workspace</div>
            <div className="kv-list">
              <span className="kv-k">Company</span>
              <span className="kv-v">{companyDisplayName}</span>
              <span className="kv-k">View</span>
              <span className="kv-v">{viewLabel}</span>
            </div>
          </section>
        )}
      </div>
    </aside>
  );
}
