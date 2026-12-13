/**
 * Always-On, Screenshot-Legible Right-Side Properties Inspector
 *
 * Non-negotiable product invariant:
 * - ZERO "Ask your agent…", ZERO "Copy Pick" prompt builders, ZERO chat drawers,
 *   ZERO LLM API key inputs, ZERO in-app "Revision requests" prompt forms.
 * - Renders crisp, high-contrast structured metadata (Record ID, Kind/Area, Status Badge,
 *   Financial/Physical/3D/CNC/Lot/Verification properties, and Canonical Deep-Link Route)
 *   so one full-window screenshot provides complete context to external harnesses.
 */

import { useState } from "react";
import { Check, Copy, Database, Link as LinkIcon, SlidersHorizontal, X } from "lucide-react";
import { useAppState } from "../state/AppStateContext";
import type { StatusTone } from "../types/domain";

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

export function PropertiesInspector() {
  const { inspected, inspectorOpen, setInspectorOpen, activeTenant, area, destination } =
    useAppState();
  const [copied, setCopied] = useState(false);

  if (!inspectorOpen) return null;

  const deepLink =
    inspected?.deepLink ?? `bomcad://${activeTenant}/${area}/${destination.replace(".", "/")}`;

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
            <SlidersHorizontal size={12} />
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
            <X size={13} />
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
            <div className="inspector-record-id">{activeTenant}</div>
            <div className="inspector-title">Select any record to inspect</div>
            <div style={{ fontSize: "var(--text-xs)", color: "var(--text-muted)" }}>
              Click any table row, 3D solid, planned order, bank feed line, check, remnant, or
              proposal to display exact IDs, GL accounts, dimensions, and verification status.
            </div>
          </>
        )}
      </div>

      <div className="inspector-body">
        {inspected ? (
          <>
            {inspected.sapLineage && (
              <section
                className="inspector-sap-lineage"
                aria-label="SAP Source Lineage and Custom ZZ Extensions"
                data-testid="inspector-sap-lineage"
              >
                <div className="inspector-sap-lineage-title">
                  <span style={{ display: "inline-flex", alignItems: "center", gap: 5 }}>
                    <Database size={12} />
                    <span>SAP Source Lineage & Custom ZZ_* Extensions</span>
                  </span>
                  {inspected.sapLineage.mandt && (
                    <span className="badge badge-teal mono">MANDT {inspected.sapLineage.mandt}</span>
                  )}
                </div>
                <div className="inspector-kv">
                  <span className="inspector-k">Source Table</span>
                  <span className="inspector-v mono num" style={{ fontWeight: 700 }}>
                    {inspected.sapLineage.sourceTable}
                  </span>
                </div>
                <div className="inspector-kv">
                  <span className="inspector-k">SAP Key</span>
                  <span className="inspector-v mono num">{inspected.sapLineage.sapKey}</span>
                </div>
                {inspected.sapLineage.mandt && (
                  <div className="inspector-kv">
                    <span className="inspector-k">Client (MANDT)</span>
                    <span className="inspector-v mono num">{inspected.sapLineage.mandt}</span>
                  </div>
                )}
                {inspected.sapLineage.scalingNote && (
                  <div className="inspector-kv">
                    <span className="inspector-k">Scaling / FX Note</span>
                    <span
                      className="inspector-v mono num"
                      style={{ color: "var(--accent)", fontWeight: 650 }}
                    >
                      {inspected.sapLineage.scalingNote}
                    </span>
                  </div>
                )}
                {inspected.sapLineage.rawColumnCount !== undefined && (
                  <div className="inspector-kv">
                    <span className="inspector-k">Raw Columns</span>
                    <span className="inspector-v mono num">
                      {inspected.sapLineage.rawColumnCount} preserved
                    </span>
                  </div>
                )}
                {inspected.sapLineage.zzExtensions &&
                  Object.keys(inspected.sapLineage.zzExtensions).length > 0 && (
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
                      {Object.entries(inspected.sapLineage.zzExtensions).map(([key, val]) => (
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
              <span className="inspector-k">Tenant Vault</span>
              <span className="inspector-v mono">{activeTenant}</span>
            </div>
            <div className="inspector-kv">
              <span className="inspector-k">Area</span>
              <span className="inspector-v" style={{ textTransform: "capitalize" }}>
                {area}
              </span>
            </div>
            <div className="inspector-kv">
              <span className="inspector-k">Destination</span>
              <span className="inspector-v mono">{destination}</span>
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
            <LinkIcon size={11} />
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
