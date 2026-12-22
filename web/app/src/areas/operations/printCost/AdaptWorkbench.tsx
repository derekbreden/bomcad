import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { safeEvaluateAdaptExpr } from "./adaptExpr";
import "./adaptWorkbench.css";

const DEFAULT_ENDPOINT = "https://howmuch-adapt.derekbreden.com";

const PRIVATE_HOST_KEYS = new Set([
  "plastic",
  "power",
  "labor",
  "printer",
  "extras",
  "total",
  "perPiece",
  "wage",
  "printerPrice",
  "spoolPrice",
  "cost",
  "margin",
  "profit",
  "net",
]);

export interface PatchableFieldSpec {
  key: string;
  type: "number" | "boolean" | "string";
  desc: string;
}

export interface AdaptHostSnapshot {
  summary: string;
  vars: Record<string, number>;
  raw: Record<string, unknown>;
  patchable_fields: readonly PatchableFieldSpec[];
}

interface AdaptControl {
  id: string;
  label: string;
  type: "number" | "range" | "toggle" | "select";
  value: number;
  min?: number;
  max?: number;
  step?: number;
  prefix?: string;
  unit?: string;
  basis?: string;
  options?: Array<{ label: string; value: number }>;
}

interface AdaptLine {
  id: string;
  label: string;
  expr: string;
  format?: "currency" | "number" | "percent" | "integer";
  emphasis?: "default" | "good" | "warn" | "muted";
  detail?: string;
  private?: boolean;
}

interface AdaptHeadline {
  label: string;
  expr: string;
  format?: "currency" | "number" | "percent" | "integer";
  sublabel?: string;
}

interface AdaptBuyerReply {
  title: string;
  template: string;
}

interface AdaptPinLocal {
  label: string;
  default_value: number;
  unit?: string;
  pay_expr: string;
  pay_label: string;
}

interface AdaptResponse {
  ok?: boolean;
  error?: string;
  message?: string;
  turn_id?: string;
  tool?: "patch_calculator" | "extend_workbench" | "route_to_sibling" | "build_custom_interface" | "honest_note";
  summary?: string;
  payload?: {
    title?: string;
    patches?: Record<string, unknown>;
    open_drawers?: string[];
    host_patches?: Record<string, unknown>;
    controls?: AdaptControl[];
    lines?: AdaptLine[];
    headline?: AdaptHeadline | null;
    buyer_reply?: AdaptBuyerReply | null;
    target_slug?: string;
    target_title?: string;
    target_url?: string;
    reason?: string;
    carry_lab_handoff?: boolean;
    html?: string;
    quick_answer?: string;
    note?: string;
    pin_local?: AdaptPinLocal | null;
    can_escalate?: boolean;
  };
}

interface TrailEvent {
  t: number;
  action: string;
  val: string;
}

interface TurnHistoryItem {
  prompt: string;
  tool: string;
  summary: string;
}

export interface AdaptWorkbenchProps {
  visible: boolean;
  slug: string;
  title: string;
  placeholder: string;
  privacyHref: string;
  snapshot: AdaptHostSnapshot;
  onApplyPatch: (patches: Record<string, unknown>, openDrawers?: string[]) => boolean;
}

function makeClientId(): string {
  try {
    const arr = new Uint8Array(9);
    crypto.getRandomValues(arr);
    return Array.from(arr, b => b.toString(16).padStart(2, "0")).join("");
  } catch {
    return `${Date.now().toString(36)}${Math.random().toString(36).slice(2, 8)}`;
  }
}

function fmtVal(n: number, format?: string): string {
  const v = Number.isFinite(Number(n)) ? Number(n) : 0;
  if (format === "currency") {
    const neg = v < 0 ? "-" : "";
    return `${neg}$${Math.abs(v).toFixed(2)}`;
  }
  if (format === "percent") return `${Math.round(v * 10) / 10}%`;
  if (format === "integer") return String(Math.round(v));
  if (Math.abs(v - Math.round(v)) < 1e-6) return String(Math.round(v));
  return String(Math.round(v * 100) / 100);
}

function resolveEndpoint(): string {
  const custom = (window as unknown as { HOWMUCH_ADAPT_ENDPOINT?: string }).HOWMUCH_ADAPT_ENDPOINT;
  return (typeof custom === "string" && custom.trim()) || DEFAULT_ENDPOINT;
}

function referrerHost(): string {
  try {
    return document.referrer ? new URL(document.referrer).hostname : "";
  } catch {
    return "";
  }
}

function viewportInfo(): { w: number; h: number; kind: "phone" | "tablet" | "desktop" } {
  const w = window.innerWidth || 0;
  const h = window.innerHeight || 0;
  const kind = w < 640 ? "phone" : w < 1024 ? "tablet" : "desktop";
  return { w, h, kind };
}

export function AdaptWorkbench({
  visible,
  slug,
  title,
  placeholder,
  privacyHref,
  snapshot,
  onApplyPatch,
}: AdaptWorkbenchProps) {
  const [promptInput, setPromptInput] = useState("");
  const [busy, setBusy] = useState(false);
  const [status, setStatus] = useState<{ msg: string; isErr: boolean } | null>(null);
  const [result, setResult] = useState<AdaptResponse | null>(null);
  const [lastPrompt, setLastPrompt] = useState("");
  const [controlValues, setControlValues] = useState<Record<string, number>>({});
  const [pinValue, setPinValue] = useState<number>(20);
  const [copiedReply, setCopiedReply] = useState(false);
  const [iframeHeight, setIframeHeight] = useState<number>(360);

  const wrapRef = useRef<HTMLDivElement>(null);
  const iframeRef = useRef<HTMLIFrameElement>(null);
  const pageLoadTsRef = useRef<number>(Date.now());
  const sessionIdRef = useRef<string>(makeClientId());
  const turnIndexRef = useRef<number>(0);
  const historyRef = useRef<TurnHistoryItem[]>([]);
  const hasSubmittedRef = useRef<boolean>(false);
  const activeTurnIdRef = useRef<string>("");
  const preTrailRef = useRef<TrailEvent[]>([]);
  const fuelQueueRef = useRef<TrailEvent[]>([]);
  const flushTimerRef = useRef<number | null>(null);

  const flushFuel = useCallback((useBeacon = false) => {
    if (!hasSubmittedRef.current || !activeTurnIdRef.current || !fuelQueueRef.current.length) return;
    const events = fuelQueueRef.current.splice(0, 60);
    const body = JSON.stringify({
      turn_id: activeTurnIdRef.current,
      session_id: sessionIdRef.current,
      events,
    });
    const url = `${resolveEndpoint()}/v1/fuel`;
    try {
      if (useBeacon && navigator.sendBeacon) {
        navigator.sendBeacon(url, new Blob([body], { type: "text/plain" }));
        return;
      }
      void fetch(url, {
        method: "POST",
        headers: { "Content-Type": "application/json" },
        body,
        keepalive: true,
      }).catch(() => {});
    } catch {
      // Ignore network failure on optional post-adapt telemetry.
    }
  }, []);

  const queueFuel = useCallback((action: string, val = "") => {
    if (!hasSubmittedRef.current || !activeTurnIdRef.current) return;
    fuelQueueRef.current.push({
      t: Math.max(0, Date.now() - pageLoadTsRef.current),
      action: String(action).slice(0, 48),
      val: String(val).slice(0, 120),
    });
    if (flushTimerRef.current !== null) window.clearTimeout(flushTimerRef.current);
    flushTimerRef.current = window.setTimeout(() => flushFuel(false), 1800);
  }, [flushFuel]);

  useEffect(() => {
    function recordPre(ev: Event) {
      const target = ev.target;
      if (!(target instanceof HTMLElement)) return;
      if (wrapRef.current?.contains(target)) return;
      if (target instanceof HTMLInputElement && target.type === "file") return;
      const el = target.closest("button, input, select, summary, a");
      if (!el) return;
      const id = el.id || el.getAttribute("data-open-mode") || el.tagName.toLowerCase();
      let val = "";
      if (el instanceof HTMLInputElement || el instanceof HTMLSelectElement) {
        val = el.type === "checkbox" && el instanceof HTMLInputElement
          ? String(el.checked)
          : String(el.value || "").slice(0, 40);
      } else {
        val = (el.textContent || "").trim().replace(/\s+/g, " ").slice(0, 40);
      }
      preTrailRef.current.push({
        t: Math.max(0, Date.now() - pageLoadTsRef.current),
        action: `${ev.type}:${id}`.slice(0, 48),
        val: val.slice(0, 60),
      });
      if (preTrailRef.current.length > 30) {
        preTrailRef.current.splice(0, preTrailRef.current.length - 30);
      }
    }

    function onPageHide() {
      if (!hasSubmittedRef.current) return;
      queueFuel("pagehide_dwell", String(Math.max(0, Date.now() - pageLoadTsRef.current)));
      flushFuel(true);
    }

    document.addEventListener("click", recordPre, true);
    document.addEventListener("change", recordPre, true);
    window.addEventListener("pagehide", onPageHide);
    return () => {
      document.removeEventListener("click", recordPre, true);
      document.removeEventListener("change", recordPre, true);
      window.removeEventListener("pagehide", onPageHide);
      if (flushTimerRef.current !== null) window.clearTimeout(flushTimerRef.current);
    };
  }, [flushFuel, queueFuel]);

  useEffect(() => {
    if (result?.tool !== "build_custom_interface") return;
    function onMessage(ev: MessageEvent) {
      if (!iframeRef.current || ev.source !== iframeRef.current.contentWindow) return;
      const d = ev.data;
      if (!d || typeof d !== "object") return;
      if (d.type === "adapt:height" && Number.isFinite(Number(d.height))) {
        const nextH = Math.max(260, Math.min(1800, Math.round(Number(d.height))));
        setIframeHeight(prev => (Math.abs(nextH - prev) > 6 ? nextH : prev));
      } else if (d.type === "adapt:event") {
        queueFuel(`iframe_${String(d.action || "ev")}`, String(d.name || d.val || ""));
      } else if (d.type === "adapt:error") {
        queueFuel("iframe_runtime_error", String(d.message || "error"));
      }
    }
    window.addEventListener("message", onMessage);
    return () => window.removeEventListener("message", onMessage);
  }, [result?.tool, queueFuel]);

  useEffect(() => {
    if (result?.tool !== "build_custom_interface" || !iframeRef.current?.contentWindow) return;
    try {
      iframeRef.current.contentWindow.postMessage(
        { type: "adapt:host-state", summary: snapshot.summary, vars: snapshot.vars },
        "*",
      );
    } catch {
      // Ignore postMessage failure before sandbox document initializes.
    }
  }, [result?.tool, snapshot.summary, snapshot.vars]);

  const submitPrompt = useCallback(async (rawText: string, mode: "auto" | "custom_interface" = "auto") => {
    const prompt = rawText.trim();
    if (prompt.length < 2 || busy) return;
    setBusy(true);
    setLastPrompt(prompt);
    setStatus({
      msg: mode === "custom_interface"
        ? "Building a custom layout for your numbers…"
        : "Adapting from your current numbers…",
      isErr: false,
    });

    const controller = new AbortController();
    const timeoutId = window.setTimeout(() => controller.abort(), 55000);
    try {
      const resp = await fetch(`${resolveEndpoint()}/v1/adapt`, {
        method: "POST",
        headers: { "Content-Type": "application/json" },
        signal: controller.signal,
        body: JSON.stringify({
          session_id: sessionIdRef.current,
          turn_index: turnIndexRef.current,
          page: {
            slug,
            path: window.location.pathname,
            title,
            referrer_host: referrerHost(),
            viewport: viewportInfo(),
          },
          prompt,
          mode,
          dwell_ms: Math.max(0, Date.now() - pageLoadTsRef.current),
          pre_trail: preTrailRef.current.slice(-30),
          state: {
            summary: snapshot.summary,
            vars: snapshot.vars,
            raw: snapshot.raw,
          },
          patchable_fields: snapshot.patchable_fields,
          history: historyRef.current.slice(-4),
        }),
      });
      const data = (await resp.json().catch(() => ({}))) as AdaptResponse;
      if (!resp.ok || !data.ok) {
        const msg = data.message || (resp.status === 429
          ? "Slow down a moment and try again."
          : "Couldn’t adapt this right now — the calculator above still works offline.");
        setStatus({ msg, isErr: true });
        return;
      }

      hasSubmittedRef.current = true;
      activeTurnIdRef.current = data.turn_id || "";
      turnIndexRef.current += 1;
      historyRef.current.push({ prompt, tool: data.tool || "", summary: data.summary || "" });
      setStatus(null);
      setPromptInput("");
      setIframeHeight(360);

      const payload = data.payload || {};
      if (data.tool === "patch_calculator" && payload.patches) {
        onApplyPatch(payload.patches, payload.open_drawers);
      } else if (data.tool === "extend_workbench") {
        if (payload.host_patches && Object.keys(payload.host_patches).length > 0) {
          onApplyPatch(payload.host_patches, []);
        }
        const initial: Record<string, number> = {};
        for (const c of payload.controls || []) {
          initial[c.id] = Number(c.value) || 0;
        }
        setControlValues(initial);
      } else if (data.tool === "honest_note" && payload.pin_local) {
        setPinValue(Number(payload.pin_local.default_value) || 20);
      }

      setResult(data);
    } catch (err) {
      const msg = err instanceof Error && err.name === "AbortError"
        ? "That took too long — try a shorter note, or keep editing the calculator above."
        : "Couldn’t reach the adaptation service — the calculator above works completely offline.";
      setStatus({ msg, isErr: true });
    } finally {
      window.clearTimeout(timeoutId);
      setBusy(false);
    }
  }, [busy, onApplyPatch, slug, snapshot, title]);

  const gear1Evaluation = useMemo(() => {
    if (result?.tool !== "extend_workbench") return null;
    const payload = result.payload || {};
    const scope: Record<string, unknown> = { host: snapshot.vars };
    for (const c of payload.controls || []) {
      const val = controlValues[c.id];
      scope[c.id] = Number.isFinite(Number(val)) ? Number(val) : Number(c.value) || 0;
    }
    const lineResults: Array<{ line: AdaptLine; value: number }> = [];
    for (const line of payload.lines || []) {
      const evaluated = safeEvaluateAdaptExpr(line.expr, scope);
      const val = evaluated.ok ? evaluated.value : 0;
      scope[line.id] = val;
      lineResults.push({ line, value: val });
    }
    const headlineVal = payload.headline
      ? safeEvaluateAdaptExpr(payload.headline.expr, scope).value
      : null;

    let replyText = "";
    if (payload.buyer_reply?.template) {
      const privateIds = new Set((payload.lines || []).filter(l => l.private).map(l => l.id));
      const formatById = Object.fromEntries((payload.lines || []).map(l => [l.id, l.format]));
      replyText = payload.buyer_reply.template.replace(/(\$?)\{([a-zA-Z0-9_.]+)\}/g, (_match, dollar: string, ref: string) => {
        if (privateIds.has(ref)) return "";
        if (ref.startsWith("host.")) {
          const hk = ref.slice(5);
          if (PRIVATE_HOST_KEYS.has(hk)) return "";
          const v = snapshot.vars[hk];
          return v === undefined ? "" : `${dollar}${v}`;
        }
        if (Object.prototype.hasOwnProperty.call(scope, ref)) {
          const formatted = fmtVal(Number(scope[ref]), formatById[ref] || "currency");
          return dollar && formatted.startsWith("$") ? formatted : `${dollar}${formatted}`;
        }
        return "";
      });
    }

    return { lineResults, headlineVal, replyText };
  }, [controlValues, result, snapshot.vars]);

  const honestNotePinVal = useMemo(() => {
    if (result?.tool !== "honest_note" || !result.payload?.pin_local) return null;
    const pin = result.payload.pin_local;
    return safeEvaluateAdaptExpr(pin.pay_expr, { host: snapshot.vars, local_price: pinValue }).value;
  }, [pinValue, result, snapshot.vars]);

  if (!visible && !hasSubmittedRef.current) return null;

  const payload = result?.payload || {};

  function clearStage() {
    queueFuel("reverted_to_plain", result?.tool || "other");
    flushFuel(false);
    setResult(null);
    setStatus(null);
  }

  function copyBuyerReply(text: string) {
    void navigator.clipboard?.writeText(text).then(() => {
      setCopiedReply(true);
      queueFuel("adapt_copy_reply", "gear1");
      window.setTimeout(() => setCopiedReply(false), 1600);
    });
  }

  function downloadCustomHtml() {
    if (!payload.html) return;
    const blob = new Blob([payload.html], { type: "text/html;charset=utf-8" });
    const a = document.createElement("a");
    a.href = URL.createObjectURL(blob);
    a.download = `${slug}-custom-view.html`;
    a.click();
    window.setTimeout(() => URL.revokeObjectURL(a.href), 1000);
    queueFuel("gear2_save_html", slug);
  }

  return (
    <div ref={wrapRef} className="hm-adapt-wrap" data-slug={slug}>
      {result && (
        <div className="hm-adapt-stage">
          {result.tool === "patch_calculator" && (
            <div className="hm-adapt-card">
              <div className="hm-adapt-card-head">
                <h2 className="hm-adapt-card-title">Updated above</h2>
                <button type="button" className="hm-adapt-reset" onClick={clearStage}>Dismiss</button>
              </div>
              <p className="hm-adapt-summary">{result.summary || "Applied your change to the calculator above."}</p>
              <div className="hm-adapt-card-foot">
                <span>Live numbers above reflect this change.</span>
                {payload.can_escalate && (
                  <button
                    type="button"
                    className="hm-adapt-escalate"
                    onClick={() => {
                      queueFuel("escalate_custom_clicked", lastPrompt.slice(0, 80));
                      void submitPrompt(lastPrompt, "custom_interface");
                    }}
                  >
                    Build a custom view instead →
                  </button>
                )}
              </div>
            </div>
          )}

          {result.tool === "extend_workbench" && gear1Evaluation && (
            <div className="hm-adapt-card">
              <div className="hm-adapt-card-head">
                <h2 className="hm-adapt-card-title">{payload.title || "Added for your job"}</h2>
                <button type="button" className="hm-adapt-reset" onClick={clearStage}>Return to plain view</button>
              </div>
              {result.summary && <p className="hm-adapt-summary">{result.summary}</p>}

              {payload.headline && gear1Evaluation.headlineVal !== null && (
                <div className="hm-adapt-hero">
                  <div>
                    <span className="hm-adapt-hero-label">{payload.headline.label}</span>
                    {payload.headline.sublabel && (
                      <span className="hm-adapt-hero-sub">{payload.headline.sublabel}</span>
                    )}
                  </div>
                  <span className="hm-adapt-hero-num">
                    {fmtVal(gear1Evaluation.headlineVal, payload.headline.format)}
                  </span>
                </div>
              )}

              {(payload.controls?.length ?? 0) > 0 && (
                <div className="hm-adapt-controls">
                  {payload.controls?.map(c => {
                    const val = controlValues[c.id] ?? (Number(c.value) || 0);
                    return (
                      <div key={c.id} className="hm-adapt-ctrl">
                        {c.type === "toggle" ? (
                          <label className="hm-adapt-ctrl-toggle">
                            <input
                              type="checkbox"
                              checked={Boolean(val)}
                              onChange={e => {
                                const next = e.currentTarget.checked ? 1 : 0;
                                setControlValues(prev => ({ ...prev, [c.id]: next }));
                                queueFuel("adapt_control", c.id);
                              }}
                            />
                            <span>{c.label}</span>
                          </label>
                        ) : (
                          <>
                            <span className="hm-adapt-ctrl-label">
                              <span>{c.label}</span>
                              {c.type === "range" && <span>{c.prefix || ""}{val}{c.unit || ""}</span>}
                            </span>
                            <div className="hm-adapt-ctrl-row">
                              {c.prefix && c.type !== "range" && (
                                <span className="hm-adapt-ctrl-affix">{c.prefix}</span>
                              )}
                              {c.type === "select" ? (
                                <select
                                  value={val}
                                  onChange={e => {
                                    const next = Number(e.currentTarget.value) || 0;
                                    setControlValues(prev => ({ ...prev, [c.id]: next }));
                                    queueFuel("adapt_control", c.id);
                                  }}
                                >
                                  {(c.options || []).map(o => (
                                    <option key={`${c.id}-${o.value}`} value={o.value}>{o.label}</option>
                                  ))}
                                </select>
                              ) : c.type === "range" ? (
                                <input
                                  type="range"
                                  min={c.min ?? 0}
                                  max={c.max ?? Math.max(100, (c.value || 10) * 2)}
                                  step={c.step ?? 1}
                                  value={val}
                                  onChange={e => {
                                    const next = Number(e.currentTarget.value) || 0;
                                    setControlValues(prev => ({ ...prev, [c.id]: next }));
                                    queueFuel("adapt_control", c.id);
                                  }}
                                />
                              ) : (
                                <input
                                  type="number"
                                  inputMode="decimal"
                                  min={c.min}
                                  max={c.max}
                                  step={c.step ?? "any"}
                                  value={val}
                                  onChange={e => {
                                    const next = Number(e.currentTarget.value) || 0;
                                    setControlValues(prev => ({ ...prev, [c.id]: next }));
                                    queueFuel("adapt_control", c.id);
                                  }}
                                />
                              )}
                              {c.unit && c.type !== "range" && (
                                <span className="hm-adapt-ctrl-affix">{c.unit}</span>
                              )}
                            </div>
                          </>
                        )}
                        {c.basis && <span className="hm-adapt-basis">{c.basis}</span>}
                      </div>
                    );
                  })}
                </div>
              )}

              <div className="hm-adapt-lines">
                {gear1Evaluation.lineResults.map(({ line, value }) => (
                  <div
                    key={line.id}
                    className={`hm-adapt-line${line.emphasis && line.emphasis !== "default" ? ` is-${line.emphasis}` : ""}`}
                  >
                    <span className="hm-adapt-line-label">
                      {line.label}
                      {line.detail && <span className="hm-adapt-line-detail">{line.detail}</span>}
                    </span>
                    <span className="hm-adapt-line-val">{fmtVal(value, line.format)}</span>
                  </div>
                ))}
              </div>

              {gear1Evaluation.replyText && (
                <div className="hm-adapt-reply">
                  <div className="hm-adapt-reply-head">
                    <span className="hm-adapt-reply-title">
                      {payload.buyer_reply?.title || "Message for your buyer"}
                    </span>
                    <button
                      type="button"
                      className="hm-adapt-btn"
                      onClick={() => copyBuyerReply(gear1Evaluation.replyText)}
                    >
                      {copiedReply ? "Copied" : "Copy reply"}
                    </button>
                  </div>
                  <p className="hm-adapt-reply-text">{gear1Evaluation.replyText}</p>
                </div>
              )}

              <div className="hm-adapt-card-foot">
                <span>Linked live to the calculator above — change any number above to recalculate.</span>
                {payload.can_escalate && (
                  <button
                    type="button"
                    className="hm-adapt-escalate"
                    onClick={() => {
                      queueFuel("escalate_custom_clicked", lastPrompt.slice(0, 80));
                      void submitPrompt(lastPrompt, "custom_interface");
                    }}
                  >
                    Turn into a full custom view →
                  </button>
                )}
              </div>
            </div>
          )}

          {result.tool === "route_to_sibling" && (
            <div className="hm-adapt-card">
              <div className="hm-adapt-card-head">
                <h2 className="hm-adapt-card-title">{payload.target_title || payload.target_slug}</h2>
                <button type="button" className="hm-adapt-reset" onClick={clearStage}>Dismiss</button>
              </div>
              <p className="hm-adapt-summary">{payload.reason || result.summary}</p>
              <div className="hm-adapt-card-foot">
                <a
                  className="hm-adapt-btn primary"
                  href={payload.target_url || `https://howmuchshouldichargefor.com/${payload.target_slug || ""}`}
                  onClick={() => {
                    queueFuel("sibling_handoff_clicked", payload.target_slug || "");
                    flushFuel(true);
                  }}
                >
                  Open {payload.target_title || payload.target_slug} →
                </a>
                {payload.can_escalate && (
                  <button
                    type="button"
                    className="hm-adapt-escalate"
                    onClick={() => {
                      queueFuel("escalate_custom_clicked", lastPrompt.slice(0, 80));
                      void submitPrompt(lastPrompt, "custom_interface");
                    }}
                  >
                    Build a custom view here instead →
                  </button>
                )}
              </div>
            </div>
          )}

          {result.tool === "build_custom_interface" && (
            <div className="hm-adapt-card">
              <div className="hm-adapt-iframe-head">
                <div>
                  <h2 className="hm-adapt-card-title">{payload.title || "Custom view"}</h2>
                  {payload.quick_answer && (
                    <p className="hm-adapt-summary">{payload.quick_answer}</p>
                  )}
                </div>
                <div className="hm-adapt-iframe-actions">
                  <button type="button" className="hm-adapt-btn" onClick={downloadCustomHtml}>Save HTML</button>
                  <button type="button" className="hm-adapt-reset" onClick={clearStage}>Return to plain view</button>
                </div>
              </div>
              <iframe
                ref={iframeRef}
                className="hm-adapt-iframe"
                sandbox="allow-scripts"
                referrerPolicy="no-referrer"
                title={payload.title || "Tailored calculator view"}
                srcDoc={payload.html || ""}
                style={{ height: `${iframeHeight}px` }}
                onLoad={() => {
                  try {
                    iframeRef.current?.contentWindow?.postMessage(
                      { type: "adapt:host-state", summary: snapshot.summary, vars: snapshot.vars },
                      "*",
                    );
                  } catch {
                    // Ignore postMessage failure if sandbox has navigated.
                  }
                }}
              />
            </div>
          )}

          {result.tool === "honest_note" && (
            <div className="hm-adapt-card">
              <div className="hm-adapt-card-head">
                <h2 className="hm-adapt-card-title">{payload.title || "Quick note"}</h2>
                <button type="button" className="hm-adapt-reset" onClick={clearStage}>Dismiss</button>
              </div>
              <p className="hm-adapt-summary">{payload.note || result.summary}</p>
              {payload.pin_local && honestNotePinVal !== null && (
                <div className="hm-adapt-controls">
                  <div className="hm-adapt-ctrl">
                    <span className="hm-adapt-ctrl-label">{payload.pin_local.label}</span>
                    <div className="hm-adapt-ctrl-row">
                      {payload.pin_local.unit === "$" && <span className="hm-adapt-ctrl-affix">$</span>}
                      <input
                        type="number"
                        step="any"
                        value={pinValue}
                        onChange={e => {
                          setPinValue(Number(e.currentTarget.value) || 0);
                          queueFuel("pin_local_changed", e.currentTarget.value);
                        }}
                      />
                    </div>
                  </div>
                  <div className="hm-adapt-ctrl">
                    <span className="hm-adapt-ctrl-label">{payload.pin_local.pay_label}</span>
                    <span className="hm-adapt-hero-num">{fmtVal(honestNotePinVal, "currency")}</span>
                  </div>
                </div>
              )}
              {payload.can_escalate && (
                <div className="hm-adapt-card-foot">
                  <span />
                  <button
                    type="button"
                    className="hm-adapt-escalate"
                    onClick={() => {
                      queueFuel("escalate_custom_clicked", lastPrompt.slice(0, 80));
                      void submitPrompt(lastPrompt, "custom_interface");
                    }}
                  >
                    Build a custom view for this →
                  </button>
                </div>
              )}
            </div>
          )}
        </div>
      )}

      <div className="hm-adapt-bar">
        <div className="hm-adapt-bar-meta">
          <span className="hm-adapt-live-dot" aria-hidden="true" />
          <span className="hm-adapt-live-ctx">
            {snapshot.summary ? `Connected to ${snapshot.summary}` : "Connected to this page"}
          </span>
        </div>
        <form
          className="hm-adapt-form"
          autoComplete="off"
          onSubmit={e => {
            e.preventDefault();
            void submitPrompt(promptInput, "auto");
          }}
        >
          <input
            className="hm-adapt-input"
            type="text"
            maxLength={500}
            aria-label="Describe a different detail or job to adapt this calculator"
            placeholder={placeholder}
            value={promptInput}
            onChange={e => setPromptInput(e.currentTarget.value)}
          />
          <button
            className="hm-adapt-submit"
            type="submit"
            disabled={busy || promptInput.trim().length < 2}
          >
            {busy ? "Adapting…" : "Adapt view →"}
          </button>
        </form>
        {status && (
          <p className={`hm-adapt-status${status.isErr ? " is-err" : ""}`} role="status" aria-live="polite">
            {status.msg}
          </p>
        )}
      </div>

      <div className="hm-adapt-privacy-note">
        <span>Optional — nothing is sent unless you submit this box.</span>
        <a href={privacyHref}>Privacy</a>
      </div>
    </div>
  );
}
