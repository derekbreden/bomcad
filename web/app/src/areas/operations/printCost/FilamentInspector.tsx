import { useEffect, useRef, useState } from "react";
import { ExternalLink, Link2, Sparkles, X } from "lucide-react";
import { formatMoney } from "../../../lib/format";
import { SPOOL_WEIGHT_OPTIONS } from "./printMaterials";
import { resolveProductUrl } from "./productUrl";
import type { PrintShopFilament } from "./printCostWork";

interface FilamentInspectorProps {
  filament: PrintShopFilament | null;
  allowServerFetch: boolean;
  onClose: () => void;
  onChange: (id: string, patch: Partial<PrintShopFilament>) => void;
  onUseInCalculator: (filament: PrintShopFilament) => void;
}

const SAMPLE_URLS: Readonly<Record<string, { url: string; pricePerKg: number; vendor: string; productName: string; spoolGrams: number }>> = {
  PETG: {
    url: "https://us.polymaker.com/products/fiberon-pet-gf15-black-3kg",
    pricePerKg: 45,
    vendor: "Polymaker",
    productName: "Fiberon PET-GF15 · Black (3 kg)",
    spoolGrams: 3000,
  },
  PLA: {
    url: "https://us.store.bambulab.com/products/pla-matte-ash-grey-1kg",
    pricePerKg: 19.99,
    vendor: "Bambu Lab",
    productName: "PLA Matte · Ash Grey (1 kg)",
    spoolGrams: 1000,
  },
  ASA: {
    url: "https://us.store.bambulab.com/products/asa-black-1kg",
    pricePerKg: 29.99,
    vendor: "Bambu Lab",
    productName: "ASA · Black (1 kg)",
    spoolGrams: 1000,
  },
};

export function FilamentInspector({
  filament,
  allowServerFetch,
  onClose,
  onChange,
  onUseInCalculator,
}: FilamentInspectorProps) {
  const [urlDraft, setUrlDraft] = useState("");
  const [fetching, setFetching] = useState(false);
  const [statusNote, setStatusNote] = useState("");
  const asideRef = useRef<HTMLElement>(null);

  useEffect(() => {
    setUrlDraft(filament?.productUrl ?? "");
    setStatusNote("");
    if (filament?.id) {
      asideRef.current?.focus({ preventScroll: true });
    }
  }, [filament?.id, filament?.productUrl]);

  useEffect(() => {
    if (!filament) return;
    const onKey = (ev: KeyboardEvent) => {
      if (ev.key === "Escape") onClose();
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [filament, onClose]);

  if (!filament) return null;

  const monthlySpend = filament.pricePerKg && filament.pricePerKg > 0
    ? ((filament.usedGrams / 1000) * filament.pricePerKg) / 3
    : null;

  async function handleUrlLookup(raw?: string) {
    if (!filament) return;
    const targetUrl = (raw ?? urlDraft).trim();
    if (!targetUrl) {
      setStatusNote("Paste a supplier product URL (Bambu Lab, Polymaker, Prusament, Amazon).");
      return;
    }
    setFetching(true);
    setStatusNote("");
    try {
      const parsed = await resolveProductUrl(targetUrl, { allowServerFetch });
      if (!parsed) {
        setStatusNote("Enter a full http:// or https:// product URL.");
        return;
      }
      const patch: Partial<PrintShopFilament> = {
        productUrl: parsed.canonicalUrl,
        ...(parsed.vendor ? { vendor: parsed.vendor } : {}),
        ...(parsed.title ? { productName: parsed.title } : {}),
        ...(parsed.spoolGrams ? { spoolGrams: parsed.spoolGrams } : {}),
        ...(parsed.material ? { material: parsed.material } : {}),
      };
      if (parsed.price && parsed.price > 0) {
        const kg = (parsed.spoolGrams ?? filament.spoolGrams) / 1000;
        patch.pricePerKg = Number((parsed.price / Math.max(0.1, kg)).toFixed(2));
        setStatusNote(`Fetched ${parsed.title ?? "product"} (${formatMoney(parsed.price)}).`);
      } else {
        setStatusNote(
          parsed.title
            ? `Linked ${parsed.title}${parsed.vendor ? ` (${parsed.vendor})` : ""}. Enter your paid $/kg above.`
            : "Link saved. Enter your paid $/kg above.",
        );
      }
      onChange(filament.id, patch);
    } finally {
      setFetching(false);
    }
  }

  function applySampleUrl() {
    if (!filament) return;
    const isClear = filament.series.toLowerCase().includes("translucent") || filament.label.toLowerCase().includes("clear");
    const sample = isClear
      ? {
          url: "https://us.store.bambulab.com/products/petg-translucent-clear-1kg",
          pricePerKg: 24.99,
          vendor: "Bambu Lab",
          productName: "PETG Translucent · Clear (1 kg)",
          spoolGrams: 1000,
        }
      : SAMPLE_URLS[filament.material] ?? SAMPLE_URLS.PETG;
    setUrlDraft(sample.url);
    onChange(filament.id, {
      productUrl: sample.url,
      pricePerKg: sample.pricePerKg,
      vendor: sample.vendor,
      productName: sample.productName,
      spoolGrams: sample.spoolGrams,
    });
    setStatusNote(`Linked ${sample.productName} at ${formatMoney(sample.pricePerKg)}/kg.`);
  }

  return (
    <>
      <div className="pc-inspector-backdrop" aria-hidden="true" onClick={onClose} />
      <aside
        ref={asideRef}
        tabIndex={-1}
        className="pc-inspector"
        aria-label={`${filament.label} material inspector`}
      >
      <div className="pc-insp-head">
        <div>
          <span className="pc-insp-kicker">Material Inspector</span>
          <h3>
            <span className="pc-swatch" style={{ background: filament.color }} aria-hidden="true" />
            {filament.label}
          </h3>
        </div>
        <button
          type="button"
          className="icon-btn"
          aria-label="Close material inspector"
          onClick={onClose}
        >
          <X size={16} />
        </button>
      </div>

      <div className="pc-insp-body">
        <label className="pc-insp-field">
          <span>Price per kg (USD)</span>
          <input
            type="number"
            className="input"
            min="0"
            max="500"
            step="0.5"
            placeholder="e.g. 24.99"
            value={filament.pricePerKg ?? ""}
            onChange={e => {
              const raw = e.currentTarget.value.trim();
              const num = Number(raw);
              onChange(filament.id, {
                pricePerKg: raw && Number.isFinite(num) && num > 0 ? num : null,
              });
            }}
          />
        </label>

        <label className="pc-insp-field">
          <span>Spool weight</span>
          <select
            className="select"
            value={filament.spoolGrams}
            onChange={e => onChange(filament.id, { spoolGrams: Number(e.currentTarget.value) || 1000 })}
          >
            {SPOOL_WEIGHT_OPTIONS.map(g => (
              <option key={g} value={g}>
                {g >= 1000 ? `${g / 1000} kg spool` : `${g} g spool`}
              </option>
            ))}
          </select>
        </label>

        <div className="pc-insp-field">
          <label htmlFor="pc-product-url">Product URL (fills brand, spool size &amp; price)</label>
          <input
            id="pc-product-url"
            type="url"
            className="input"
            placeholder="https://us.store.bambulab.com/products/..."
            value={urlDraft}
            onChange={e => setUrlDraft(e.currentTarget.value)}
            onKeyDown={e => {
              if (e.key === "Enter") {
                e.preventDefault();
                void handleUrlLookup();
              }
            }}
          />
          <div className="pc-insp-url-actions">
            <button
              type="button"
              className="btn btn-primary"
              disabled={fetching}
              onClick={() => void handleUrlLookup()}
            >
              <Link2 size={14} /> {fetching ? "Reading URL…" : "Link product URL"}
            </button>
            {!filament.productUrl && (
              <button type="button" className="btn btn-ghost" onClick={applySampleUrl}>
                <Sparkles size={13} /> Try sample URL
              </button>
            )}
          </div>
          {statusNote && <p className="pc-insp-note" role="status">{statusNote}</p>}
        </div>

        {(filament.productName || filament.vendor) && (
          <div className="pc-linked-card">
            <div className="pc-linked-title">{filament.productName || filament.series}</div>
            <div className="pc-linked-sub">
              <span>{filament.vendor || "Linked supplier"}</span>
              {filament.productUrl && (
                <a href={filament.productUrl} target="_blank" rel="noreferrer">
                  Open <ExternalLink size={11} />
                </a>
              )}
            </div>
          </div>
        )}

        <dl className="pc-insp-kv">
          <div>
            <dt>Auto ID</dt>
            <dd className="mono">{filament.id}</dd>
          </div>
          <div>
            <dt>Polymer</dt>
            <dd>{filament.material}</dd>
          </div>
          <div>
            <dt>Logged used</dt>
            <dd className="mono">{(filament.usedGrams / 1000).toFixed(2)} kg</dd>
          </div>
          <div>
            <dt>Spool left</dt>
            <dd className="mono">{filament.remainPercent}%</dd>
          </div>
          {monthlySpend !== null && (
            <div>
              <dt>Monthly spend</dt>
              <dd className="mono">{formatMoney(monthlySpend)}/mo</dd>
            </div>
          )}
          {filament.amsSlot && (
            <div>
              <dt>Slot</dt>
              <dd className="mono">{filament.amsSlot}</dd>
            </div>
          )}
        </dl>

        <button
          type="button"
          className="btn"
          style={{ width: "100%", justifyContent: "center" }}
          onClick={() => onUseInCalculator(filament)}
        >
          Use in single-print calculator
        </button>
      </div>
    </aside>
    </>
  );
}
