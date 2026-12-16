import { useState } from "react";
import { useQueries, useQueryClient } from "@tanstack/react-query";
import { ArrowRight, FileUp, LockKeyhole, Plus, Trash2 } from "lucide-react";
import { bomcadApi, formatApiError } from "../../api/client";
import { NewCustomer, NewQuoteItem } from "./SalesQuoteRecords";
import { formatMoney, todayIsoDate } from "../../lib/format";
import { inBrowserSample } from "../../lib/browserSample";
import { unitOptions } from "../../lib/stockUnits";
import type { ItemRecord, BomRecord, QuoteLineRecord, SalesOrderRecord, SalesPriceLookupResponse } from "../../types/domain";
import { MachiningFields } from "../engineering/MachiningFields";
import { machineCost, savedMachine, type MachineTime } from "../engineering/machineTime";
import { batchPrice, type QuoteStudy } from "../engineering/quoteStudy";
import { PriceComparison, PreviousOrder, RepeatTarget, type PriorOrder } from "./PreviousOrder";
import { useOrderReport } from "./BatchHistory";
import { previousResult, quoteAmount, recordedCost } from "./repeatPricing";
import { OfferRequest } from "./buyer/ReviewReply";
import { describeReply, newSampleKey, proposedEntries, replyLines, replyStudy, sampleRevision, type BuyerReply } from "./buyer/offer";
import { repeatEntries, repeatProblem, repeatReference, repeatStudy, repriceStudy } from "./repeatOffer";
import { useCatalog, usePlantStock } from "./useMaterialRecords";
import type { MultiPlantPartDto } from "./InventoryRemnantsView";
import { OfferChoices, OfferCosts, OptionDelivery, useBatchOffer } from "./BatchOffer";
import { DeliveryCheck } from "./DeliveryCheck";
import { requestedShipDate, revisionLine, studyOf } from "./SalesStudy";
import { checkCorrection } from "./quoteCorrections";
import { CorrectionTerms } from "./QuoteCorrection";
import { normalizeOrderUnit, nonStock } from "./SalesQuoteModel";
import { makeEntry, readInquiry, readQuoteSheet, type QuoteEntry } from "./SalesQuoteInput";
import type { QuoteSeed, QuoteStart, SalesCustomer, SalesItem, UnifiedQuoteRow } from "./SalesQuoteModel";

const commonQuoteUnits = new Set(["ea", "hr"]);
const quoteUnitOptions = [
  ...unitOptions.filter(unit => commonQuoteUnits.has(unit.value)),
  ...unitOptions.filter(unit => !commonQuoteUnits.has(unit.value)),
];

interface EditorProps {
  tenant: string;
  company: string;
  source: QuoteStart;
  study?: QuoteStudy;
  batches?: QuoteStudy[];
  original?: UnifiedQuoteRow;
  request?: QuoteSeed;
  reply?: BuyerReply;
  repeat?: SalesOrderRecord;
  live: boolean;
  service?: boolean;
  canAddItems: boolean;
  customers: SalesCustomer[];
  items: SalesItem[];
  onCancel: () => void;
  onConfigure: () => void;
  onSaved: (id: string) => void;
}

function validForMonth() {
  const date = new Date(`${todayIsoDate()}T00:00Z`);
  date.setUTCDate(date.getUTCDate() + 30);
  return date.toISOString().slice(0, 10);
}

function amount(value: string | null): number {
  if (!value || !/^\d+(?:\.\d+)?$/.test(value)) return NaN;
  return Number(value);
}

export function SalesQuoteEditor(props: EditorProps) {
  return props.repeat ? <RepeatEditor {...props} repeat={props.repeat}/> : <QuoteForm {...props}/>;
}

function RepeatEditor(props: EditorProps & {repeat: SalesOrderRecord}) {
  const {tenant, repeat, live} = props;
  const {view, query} = useOrderReport(tenant, repeat, live);
  const history = {
    result: view && !query.isError ? previousResult(repeat, view, !live) : undefined,
    loading: query.isFetching,
    retry: () => void query.refetch(),
  };
  return <QuoteForm {...props} history={history}/>;
}

function QuoteForm({ tenant, company, source, study: draft, batches, original, request: estimate, repeat, reply, live, service, canAddItems, customers: savedCustomers, items: savedItems, onCancel, onConfigure, onSaved, history }: EditorProps & {history?: PriorOrder}) {
  const serviceEstimate = service && source === "blank" && !repeat && !reply;
  const needsSellerName = serviceEstimate && inBrowserSample && !live;
  const queryClient = useQueryClient();
  const samplePrices = live ? undefined : queryClient.getQueryData<SalesPriceLookupResponse[]>(["sales-sample-prices", tenant]);
  const [newItemFor, setNewItemFor] = useState<number | null>(null);
  const [createdItems, setCreatedItems] = useState<SalesItem[]>([]);
  const items = [...createdItems.filter((item) => !savedItems.some((s) => s.id === item.id)), ...savedItems];
  const [addCustomer, setAddCustomer] = useState(false);
  const [sender, setSender] = useState<ReturnType<typeof readInquiry>["sender"]>();
  const [created, setCreated] = useState<SalesCustomer>();
  const customers = created && !savedCustomers.some((c) => c.id === created.id)
    ? [created, ...savedCustomers] : savedCustomers;
  const drawings = items.filter((item) => item.cad_file || item.cad_part_id);
  const sampleValve = items.find((i) => i.id === "MHC-VALVE-ASSY");
  const proposed = reply && replyLines(reply.quote, reply.choice)[0];
  const prior = reply ? replyStudy(reply.quote, reply.choice) : studyOf(repeat);
  const previous = history?.result;
  const revision = draft ?? prior;
  const [customerId, setCustomerId] = useState(estimate?.customerId ?? reply?.quote.customerId ?? original?.customerId ?? repeat?.customer_id ?? (!live && (draft || source === "design") ? customers[0]?.id ?? "" : ""));
  const [title, setTitle] = useState(() => estimate ? estimate.title : reply ? reply.quote.title : revision ? [
    revision.partName, "Rev " + revision.toRevision, original && original.status !== "draft" && "Update to " + original.id,
  ].filter(Boolean).join(" · ") : "");
  const [chosenTarget, setChosenTarget] = useState<number>();
  const [sellerName, setSellerName] = useState("");
  const basis = proposed?.configuration_json ?? original?.lines[0]?.configuration_json ?? repeat?.lines[0]?.configuration_json;
  const savedTime = revision && (savedMachine(basis) ?? draft?.machineTime);
  const [time, setTime] = useState<MachineTime | undefined>(savedTime);
  const [fixed, setFixed] = useState(() => savedTime ? Number(savedTime.fixedCost) ? savedTime.fixedCost : ""
    : repeat ? "" : String(basis?.additional_batch_cost ?? draft?.additionalBatchCost ?? ""));
  const offer = useBatchOffer(batches, fixed, time);
  const [shipDate, setShipDate] = useState(reply ? reply.ship || requestedShipDate(reply.quote) || "" : original && requestedShipDate(original) || "");
  const [reference, setReference] = useState("");
  const [validUntil, setValidUntil] = useState(() => original?.validUntil || validForMonth());
  const [notes, setNotes] = useState(reply?.quote.notes || original?.notes || "");
  const [entries, setEntries] = useState<QuoteEntry[]>(() => reply ? proposedEntries(reply) : repeat ? repeatEntries(repeat) : [
    draft ? { part: draft.partId, quantity: String(draft.quantity), unit: draft.unit, description: draft.description, price: draft.unitPrice }
      : !live && source === "design" ? makeEntry(sampleValve ?? items[0], sampleValve ? "30" : "1")
      : { ...makeEntry(), ...(estimate && { description: estimate.title }) },
    ...original?.lines.slice(1).map(l => ({ part: l.item_id || "", quantity: l.qty, unit: l.unit,
      price: l.unit_price, description: l.description, cost: String(l.configuration_json?.estimated_unit_cost ?? "") })) ?? [],
  ]);
  const [importing, setImporting] = useState(source === "sheet" || source === "inquiry");
  const [paste, setPaste] = useState("");
  const [error, setError] = useState("");
  const [saving, setSaving] = useState(false);
  const customer = customers.find((c) => c.id === customerId);
  const isInquiry = source === "inquiry";
  const today = todayIsoDate();
  const [repeatRequest] = useState(() => prior ? crypto.getRandomValues(new Uint32Array(4)).join("-") : "");
  const catalog = useCatalog<ItemRecord>(tenant, "items", !!prior && live);
  const boms = useCatalog<BomRecord>(tenant, "boms", !!prior && live);
  const stock = usePlantStock(tenant, company, !!repeat && live);
  let study = draft;
  let problem = repeat && repeatProblem(repeat, entries, items);
  if (original?.lines.slice(1).some(l => l.is_configured_mto || l.configured_sku)) {
    problem = "Review the other configured items separately before replacing this offer.";
  }
  if ((repeat || reply) && prior) {
    if (catalog.isFetching || boms.isFetching) problem = "Checking the current assembly…";
    if (catalog.isError || boms.isError || !catalog.data || !boms.data) problem ||= "Check this revision in BOM.";
    else try {
      const qty = Number(entries[0].quantity);
      study = repeat ? repeatStudy(tenant, repeat, qty, today, repeatRequest, catalog.data, boms.data)
        : repriceStudy(tenant, prior, company, prior.plant || "", "quote " + reply!.quote.id, qty, today, repeatRequest, catalog.data, boms.data);
    } catch (e) { problem = (e as Error).message; }
  }
  const budget = !!repeat && entries[0]?.previousLine != null;
  const previousBudget = previous?.extra || previous?.allowance;
  const machine = study && time ? machineCost(study.quantity, fixed, time) : undefined;
  const extra = study && time ? machine?.total.toFixed(2) ?? "" : fixed;
  const target = study && study.targetMargin !== null && study.materialCost !== null
    ? batchPrice(study.materialCost, study.quantity, fixed, undefined, {by: "margin", value: String(study.targetMargin)}, time)
    : undefined;
  const request = entries.map((entry) => ({
    company, customer_id: customerId || undefined, part_id: entry.part,
    qty: amount(entry.quantity),
    proposed_unit_price: Number.isFinite(amount(entry.price)) ? entry.price! : undefined,
  }));
  const lookups = useQueries({ queries: request.map((body, index) => ({
    queryKey: ["sales-quote-price", tenant, body],
    queryFn: () => bomcadApi.lookupSalesPrice(tenant, body),
    enabled: live && !(revision && index === 0) && !importing && !!body.part_id && body.qty > 0 && Number.isFinite(body.qty),
    retry: false, staleTime: repeat ? 0 : 30_000,
  })) });
  const priced = entries.map((entry, i) => {
    const sample = entry.part === sampleValve?.id ? samplePrices?.filter((price) => Number(price.qty) <= Number(entry.quantity)).at(-1) : undefined;
    const lookup = { ...lookups[i], data: lookups[i].data ?? sample };
    const item = items.find((it) => it.id === entry.part);
    const price = lookup.data;
    const basis = prior && i === 0 ? target?.unitPrice : price?.net_unit_price ?? item?.default_sell_price;
    const suggested = basis && Number(basis) > 0 ? Number(basis).toFixed(2) : "";
    const chosen = entry.price ?? suggested;
    const unit = amount(chosen);
    const quantity = amount(entry.quantity);
    const recorded = repeat && recordedCost(repeat, entry, item?.kind, previous);
    const stale = entry.recorded && (!recorded || recorded.quantity !== entry.recorded.quantity || recorded.amount !== entry.recorded.amount);
    const currentCost = amount(item ? price?.unit_cost ?? item.standard_unit_cost_6dp ?? null : entry.cost ?? null);
    const unitCost = entry.recorded ? Number(entry.recorded.amount) / Number(entry.recorded.quantity) : currentCost;
    const invalidCost = !item && !!entry.cost && (!/^\d+(?:\.\d{1,6})?$/.test(entry.cost) || !Number.isFinite(unitCost * quantity));
    const direct = i === 0 && study ? study.materialCost ?? NaN : quantity * unitCost;
    const cost = i === 0 && study && time && !machine ? NaN : direct + (i === 0 && (budget || study) ? Number(extra) : 0);
    const total = quoteAmount(unit * quantity);
    const valid = !!entry.description.trim() && quantity > 0 && Number.isFinite(total)
      && /^\d+(\.\d{1,2})?$/.test(chosen) && !lookup.isFetching;
    return { item, suggested, chosen, unit, total, valid, cost, currentCost, unitCost, lookup, invalidCost, recorded, stale };
  });
  const pricedLines = priced.filter((line) => line.valid);
  const complete = pricedLines.length === priced.length;
  const subtotal = pricedLines.reduce((sum, line) => sum + line.total, 0);
  const totalLabel = !complete && pricedLines.length > 0
    ? "Priced lines subtotal"
    : `${entries.length} ${entries.length === 1 ? "item" : "items"}`;
  const cost = quoteAmount(priced.reduce((sum, p) => sum + quoteAmount(p.cost), 0));
  const margin = subtotal > 0 && Number.isFinite(cost) ? (subtotal - cost) / subtotal * 100 : null;
  const checking = priced.some((p) => p.lookup.isFetching);
  const priceApproval = priced.some((p) => p.lookup.data?.requires_pricing_approval || p.lookup.data?.below_margin_floor);
  const issue = problem || offer?.issue || (needsSellerName && !sellerName.trim() ? "Enter your business name for the printed estimate."
    : !customer ? "Choose a customer." : validUntil < today ? "Choose a current or future date."
    : shipDate && shipDate < today ? "Choose today or a future ship date."
    : study && time && !machine ? "Check the machine time, hourly rate and other fixed costs."
    : (study || budget) && extra && (!/^\d+(\.\d{1,2})?$/.test(extra) || !Number.isFinite(Number(extra))) ? "Enter other costs in dollars and cents."
    : priced.some(p => p.stale) ? "The delivery changed. Switch to the current cost before saving."
    : priced.some(p => p.invalidCost) ? "Check the private cost per unit. Use a positive amount or zero, or leave it blank."
    : checking ? "Checking prices…" : !complete ? "Include a description, positive quantity and unit price on every line." : "");
  const update = (index: number, change: Partial<QuoteEntry>) => {
    setError("");
    setEntries((current) => current.map((entry, i) => i === index ? { ...entry, ...change } : entry));
  };
  const useSource = () => {
    try {
      if (isInquiry) {
        const parsed = readInquiry(paste, items, customers);
        setCustomerId(parsed.customer?.id ?? "");
        setSender(parsed.customer ? undefined : parsed.sender);
        if (parsed.title) setTitle(parsed.title);
        setEntries(parsed.lines.length ? parsed.lines : [makeEntry()]);
      } else {
        setEntries(readQuoteSheet(paste, items));
      }
      setError("");
      setImporting(false);
    } catch (err) {
      setError(err instanceof Error ? err.message : "Check the pasted rows.");
    }
  };

  const save = async () => {
    if (saving || issue || !customer) return;
    setError("");
    const lines: QuoteLineRecord[] = offer ? [] : entries.map((entry, i) => ({
      line_no: (i + 1) * 10, description: entry.description.trim(), item_id: entry.part || undefined,
      qty: entry.quantity, unit: normalizeOrderUnit(entry.unit), unit_price: priced[i].unit.toFixed(2),
      line_total: priced[i].total.toFixed(2), taxable: true,
      ...(i === 0 && study ? revisionLine({
        ...study, machineTime: machine?.estimate, targetMargin: chosenTarget ?? study.targetMargin, description: entry.description.trim(), unitPrice: priced[i].unit.toFixed(2),
      }, extra, shipDate) : (!live || !entry.part) && Number.isFinite(priced[i].unitCost)
        ? { configuration_json: { estimated_unit_cost: (priced[i].cost / amount(entry.quantity)).toFixed(6) } } : {}),
    }));
    if (!study && shipDate) {
      lines[0].configuration_json = { ...lines[0].configuration_json, requested_ship_date: shipDate };
    }
    if (repeat) repeatReference(lines, entries, repeat, !study && budget ? extra : "");
    if (original) {
      lines[0].configuration_json = { ...lines[0].configuration_json, replaces_quote_id: original.id };
    }
    const enteredTitle = title.trim();
    const subject = enteredTitle || lines[0].description + (lines.length > 1 ? ` + ${lines.length - 1} more` : "");
    const payload = {
      company, id: reference.trim() || undefined, customer_id: customer.id, title: subject,
      quote_date: today, valid_until: validUntil, lines,
      mode: offer ? "mutually_exclusive_qty_breaks" : "standard_lines",
      qty_options: offer?.options(entries[0].description.trim(), shipDate), notes: notes.trim() || undefined,
    };
    setSaving(true);
    try {
      if (original && study) await checkCorrection(tenant, original, study);
      const sample = { ...payload, id: `QT-${String(Date.now()).slice(-6)}`, status:"draft", offer_key:live ? undefined : newSampleKey(),
        payment_terms_days:customer.payment_terms_days ?? 30, offer_buyer:customer.name,
        offer_seller: needsSellerName ? sellerName.trim() : undefined,
        ...(needsSellerName && enteredTitle ? { printable_job: enteredTitle } : {}) };
      const key = ["sales-quotes", tenant, company];
      const revision = reply && !live ? sampleRevision(queryClient.getQueryData<{quotes:Record<string,unknown>[]}>(key)?.quotes ?? [], reply, sample) : undefined;
      const saved = live ? reply ? await bomcadApi.reviseQuote(tenant, reply.quote.id, {
        company, title:subject, notes:notes.trim(), valid_until:validUntil, proposed_lines:lines,
        customer_request:describeReply(reply), offer_key:reply.quote.offerKey,
      }) : await bomcadApi.createSalesQuote(tenant, payload) : {quote:revision?.quote ?? sample};
      const quote = saved.quote as Record<string, unknown> | undefined;
      const id = String(quote?.id ?? ("id" in saved ? saved.id : "") ?? "");
      if (!id) throw new Error("Check the quote list before trying to save again.");
      if (revision) queryClient.setQueryData(key, {quotes:revision.quotes});
      else if (quote?.id) {
        queryClient.setQueryData<{quotes: Record<string, unknown>[]}>(
          ["sales-quotes", tenant, company],
          (data) => ({ quotes: [quote, ...(data?.quotes ?? []).filter((q) => q.id !== id)] }),
        );
      }
      if (live) await Promise.all([
        queryClient.invalidateQueries({ queryKey: ["sales-quotes", tenant] }),
        queryClient.invalidateQueries({ queryKey: ["sales-customer-360", tenant] }),
        ...(reply ? [queryClient.invalidateQueries({ queryKey:["quote-revisions",tenant] })] : []),
      ]);
      onSaved(id);
    } catch (err) {
      setError(formatApiError(err).message);
    } finally {
      setSaving(false);
    }
  };
  const example = sampleValve ?? items[0];
  const exampleCustomer = customers.find((c) => c.id === "C-NORTHSTAR") ?? customers[0];
  const sample = isInquiry
    ? `From: ${exampleCustomer?.email || exampleCustomer?.name || "Purchasing"}\nSubject: Request for pricing\n\nPlease quote 30 × ${example?.sku || "PART-01"} for our next order.`
    : `Item\tQuantity\tUnit price\n${example?.sku || "PART-01"}\t30\t${example?.default_sell_price ?? ""}`;
  if (importing) return (
    <div className="sq-editor sq-import">
      <div className="sq-section">
        <h2>{isInquiry ? "Customer inquiry" : "Spreadsheet"}</h2>
        <label className="sq-field">
          {isInquiry ? "Paste the customer’s message" : "Paste cells from Excel or Sheets, or open a CSV or TSV file"}
          <textarea className="input" rows={8} placeholder={sample} value={paste} data-testid="quote-paste"
            onChange={(e) => { setPaste(e.target.value); setError(""); }} />
        </label>
        <small>{isInquiry
          ? "Only matching items, quantities, customer and subject fill the draft. The original message stays private."
          : "Use item, quantity and optional unit price in that order, or include headings."}</small>
        {error && <p role="alert">{error}</p>}
        <div className="sq-actions">
          {!isInquiry && <label className="btn sq-file">
            <FileUp size={14} /> Open file
            <input type="file" accept=".csv,.tsv,text/csv,text/tab-separated-values" onChange={async (event) => {
              const file = event.target.files?.[0];
              if (!file) return;
              try { setPaste(await file.text()); setError(""); }
              catch { setError("Couldn’t open this file. Try pasting the cells."); }
            }} />
          </label>}
          <button className="btn-link" type="button" onClick={() => { setPaste(sample); setError(""); }}>Use example</button>
          <button className="btn" type="button" onClick={onCancel}>Cancel</button>
          <button className="btn btn-primary" disabled={!paste.trim()} onClick={useSource}>Review items <ArrowRight size={14} /></button>
        </div>
      </div>
    </div>
  );
  const shipDateField = <label className="sq-field">Requested ship date
    <input type="date" className="input" value={shipDate} min={today} onChange={(e) => setShipDate(e.target.value)}/>
  </label>;
  const quoteNumber = live && !reply && <label className="sq-field">Quote number
    <input className="input" value={reference} placeholder="Automatic" onChange={(e) => setReference(e.target.value)} />
  </label>;
  const CostSummary = serviceEstimate ? "details" : "div";
  return (
    <>
    {newItemFor !== null && <NewQuoteItem live={live} tenant={tenant} company={company}
      name={entries[newItemFor].description} estimate={entries[newItemFor].cost} price={priced[newItemFor].chosen} unit={entries[newItemFor].unit}
      onClose={() => setNewItemFor(null)} onCreated={(item) => {
        const line = entries[newItemFor];
        setCreatedItems((current) => [...current, item]);
        update(newItemFor, {
          ...makeEntry(item, line.quantity), previousLine: undefined, description: line.description || item.name, price: line.price || null,
        });
        setNewItemFor(null);
      }} />}
    {addCustomer && <NewCustomer live={live} sender={sender} tenant={tenant} company={company} customers={customers}
      onClose={() => setAddCustomer(false)} onCreated={(value) => {
        setCreated(value);
        setSender(undefined);
        setCustomerId(value.id);
        setAddCustomer(false);
      }} />}
    <form className="sq-editor" data-testid="standard-quote-builder" onSubmit={(e) => { e.preventDefault(); void save(); }}>
      <fieldset disabled={saving} className="sq-fields">
        {reply && <OfferRequest reply={reply}/>}
        {repeat && history && <PreviousOrder order={repeat} history={history}/> }
        {original && study && <CorrectionTerms original={original} revised={study} price={priced[0].valid ? formatMoney(priced[0].unit) : "—"}
          total={complete ? formatMoney(subtotal) : "—"} shipDate={shipDate} validUntil={validUntil}/>}
        {isInquiry && <details className="sq-inquiry" open={!entries.some((l) => l.part)}>
          <summary>Customer message · private</summary><p>{paste}</p>
        </details>}
        {needsSellerName && <label className="sq-field">Your business name
          <input className="input" value={sellerName} autoComplete="organization" required onChange={(e) => setSellerName(e.target.value)} />
        </label>}
        <div className={serviceEstimate ? "sq-account" : "sq-account sq-dates"}>
          <div className="sq-field">
            <div className="sq-line-heading" style={{ margin: 0 }}>
              <label htmlFor="std-quote-customer">Customer</label>
              {!reply && !repeat && !original && <button type="button" className="btn-link" onClick={() => setAddCustomer(true)}>+ New customer</button>}
            </div>
            <select id="std-quote-customer" className="input" disabled={!!reply || !!repeat || !!original} required value={customerId} onChange={(e) => setCustomerId(e.target.value)} data-testid="std-quote-customer-select">
              <option value="">Choose customer</option>
              {customers.map((c) => <option key={c.id} value={c.id}>{c.name}</option>)}
            </select>
          </div>
          <label className="sq-field">Valid until
            <input className="input" type="date" value={validUntil} min={today} required onChange={(e) => setValidUntil(e.target.value)} />
          </label>
          {!serviceEstimate && shipDateField}
        </div>
        <div className="sq-account">
          <label className="sq-field">{serviceEstimate ? "Job" : "Subject"}
            <input className="input" value={title} placeholder={entries[0].description || "Project or customer reference"} onChange={(e) => setTitle(e.target.value)} />
          </label>
          {!serviceEstimate && quoteNumber}
        </div>
        {study && <div className="sq-change">
          <div><strong>{study.partId} · Rev {study.fromRevision} → {study.toRevision}</strong>
            <small>{offer ? "Alternative batches" : "New build · " + study.quantity + " " + study.unit}</small>
          </div>
        </div>}
        {offer ? <>
          <label className="sq-field">Customer description
            <textarea className="input" rows={2} value={entries[0].description} onChange={e => update(0, {description:e.target.value})}/>
          </label>
          <OfferChoices offer={offer}/>
          <OptionDelivery studies={offer.selected.map(choice => choice.study)} tenant={tenant} company={company} live={live} requested={shipDate}/>
        </> : <>
        {study && <DeliveryCheck key={study.quantity} study={study} tenant={tenant} company={company} live={live} requested={shipDate}/>}
        {source === "design" && drawings.length > 0 && (
          <label className="sq-field">Catalog drawings
            <select className="input" data-testid="quote-drawing" value={entries[0].part} onChange={(e) => {
              const selected = drawings.find((item) => item.id === e.target.value);
              update(0, makeEntry(selected, entries[0].quantity));
            }}>
              <option value="">Choose a drawing</option>
              {drawings.map((item) => <option key={item.id} value={item.id}>{item.sku} · {item.cad_part_id ?? item.name}</option>)}
            </select>
          </label>
        )}
        <div className="sq-line-heading">
          <h2>{serviceEstimate ? "Work and materials" : "Items"}</h2>
          {!serviceEstimate && live && entries.length === 1 && !entries[0].part && !entries[0].description && !customerId && !title && !notes && (
            <button type="button" className="btn-link" onClick={onConfigure}>Configure a product <ArrowRight size={13}/></button>
          )}
        </div>
        {entries.map((entry, i) => {
          const { item, suggested, chosen, total, valid, lookup } = priced[i];
          const fromDrawing = item?.cad_file || item?.cad_part_id;
          const description = <input aria-label={`Description ${i + 1}`} placeholder="Description shown on the quote" className="input sq-description" value={entry.description}
            onChange={(e) => update(i, { description: e.target.value })} />;
          const catalog = <label className="sq-field sq-product">Item
            <select className="input" data-testid={`quote-item-${i}`} disabled={!!revision && i === 0} value={entry.part} onChange={(e) => update(i, { ...makeEntry(items.find((it) => it.id === e.target.value), entry.quantity), cost: undefined, previousLine: undefined, recorded: undefined })}>
              <option value="">Custom description</option>
              {items.map((it) => <option key={it.id} value={it.id}>{it.sku || it.id} · {it.name}</option>)}
            </select>
          </label>;
          const costFields = !item && <>
            <label className="sq-cost">
              <LockKeyhole size={12} /> Cost per {entry.unit}
              <input className="input" inputMode="decimal" placeholder="Unknown" value={entry.cost ?? ""}
                aria-label={`Private cost per ${entry.unit} for line ${i + 1}`} aria-invalid={priced[i].invalidCost}
                onChange={e => update(i, {cost: e.target.value})} />
            </label>
            {(!live || canAddItems) && <button type="button" className="btn-link" onClick={() => setNewItemFor(i)}>+ New catalog item</button>}
          </>;
          return <div className={serviceEstimate ? "sq-line sq-service-line" : "sq-line"} role="group" aria-label={`Line ${i + 1}`} key={i}>
            {serviceEstimate ? <label className="sq-field sq-description">Description{description}</label> : catalog}
            <label className="sq-field">Qty · {normalizeOrderUnit(entry.unit)}
              <input className="input" inputMode="decimal" readOnly={!!draft && i === 0} value={entry.quantity} onChange={(e) => update(i, { quantity: e.target.value })} data-testid={`quote-qty-${i}`}/>
            </label>
            <label className="sq-field">Unit price
              <input className="input" inputMode="decimal" data-testid={`quote-price-${i}`} placeholder={lookup.isFetching ? "Checking…" : "0.00"}
                value={chosen} onChange={(e) => update(i, { price: e.target.value })}/>
            </label>
            <div className="sq-field sq-money">Amount<strong>{valid ? formatMoney(total) : "—"}</strong></div>
            <button type="button" className="btn sq-remove" disabled={entries.length < 2 || (!!revision && i === 0)} aria-label={`Remove line ${i + 1}`}
              onClick={() => setEntries(entries.filter((_, j) => i !== j))}><Trash2 size={14} /></button>
            {!serviceEstimate && description}
            {repeat && <PriceComparison tracked={!nonStock(item?.kind)} order={repeat} entries={entries} entry={entry}
              current={lookup.isFetching ? NaN : priced[i].unit}
              unitCost={lookup.isFetching ? NaN : i === 0 && study ? (study.materialCost ?? NaN) / study.quantity : priced[i].currentCost}
              stock={stock.isError || stock.isFetching ? [] : (stock.data?.parts ?? []) as MultiPlantPartDto[]}
              recorded={priced[i].recorded} onRate={recorded => update(i, {recorded})}
              useLast={price => update(i, {price})}/>}
            {!item && <div className="sq-source sq-unlisted">
              <label>Unit <select aria-label={`Unit for line ${i + 1}`} value={entry.unit} className="select"
                onChange={e => update(i, {unit: e.target.value})}>
                {quoteUnitOptions.map(unit => <option key={unit.value} value={unit.value}>{unit.label}</option>)}
              </select></label>
              {!serviceEstimate && costFields}
            </div>}
            {serviceEstimate && <details className="sq-inquiry sq-line-options" open={!!item || priced[i].invalidCost}>
              <summary>Catalog and unit cost</summary>
              <div className="sq-section">{catalog}{costFields}</div>
            </details>}
            {item && (!revision || i > 0) && <div className="sq-source">
              {lookup.isError ? <span>Price check unavailable. Confirm the price or <button type="button" className="btn-link" onClick={() => void lookup.refetch()}>try again</button>.</span>
                : entry.price !== null && suggested && Number(entry.price) !== Number(suggested) ? <button type="button" className="btn-link" onClick={() => update(i, { price: null })}>Use {formatMoney(suggested)} per unit</button>
                  : lookup.data?.price_list_id ? <span>{lookup.data.price_list_id} · {formatMoney(lookup.data.list_price)} list</span> : suggested ? <span>Catalog price</span> : null}
              {fromDrawing && <span>Drawing · {item.cad_part_id || item.sku}</span>}
            </div>}
          </div>;
        })}
        <div><button type="button" className="btn" onClick={() => setEntries([...entries, makeEntry()])}><Plus size={14} /> {serviceEstimate ? "Add a line" : "Add item"}</button></div>
        </>}
        <label className="sq-field">Notes for the customer
          <textarea className="input" value={notes} placeholder="Terms, scope or delivery conditions" rows={3} onChange={(e) => setNotes(e.target.value)} />
        </label>
        {serviceEstimate && <details className="sq-inquiry sq-line-options">
          <summary>Estimate options</summary>
          <div className="sq-account">{shipDateField}{quoteNumber}</div>
        </details>}
      </fieldset>
      <aside className="sq-summary">
        <h2>{customer?.name || "Quote total"}</h2>
        {offer ? <OfferCosts offer={offer} extra={fixed} setExtra={setFixed} time={time} onTime={setTime}/> : <>
        <strong className="sq-total">{pricedLines.length ? formatMoney(subtotal) : "—"}</strong>
        <small>{totalLabel} · before tax</small>
        <CostSummary className="sq-margin">
          {serviceEstimate ? <summary>Costs and margin</summary> : <h3><LockKeyhole size={13} /> Internal estimate</h3>}
          {(study || budget) && <>
            {study && <dl><dt>Materials · Rev {study.toRevision}</dt><dd>{study.materialCost !== null ? formatMoney(study.materialCost) : "Unknown"}</dd></dl>}
            {study && <MachiningFields time={time} onTime={setTime} fixed={fixed} quantity={study.quantity}/>}
            <label className="sq-field sq-extra">{time ? "Other fixed costs" : "Other costs for this batch"}
              <input className="input" inputMode="decimal" placeholder={time ? "Tooling, freight…" : "Labor, setup, freight…"}
                value={fixed} onChange={e => setFixed(e.target.value)}/>
            </label>
            {previous && !previous.status && !extra && !time && !savedTime && !!previousBudget &&
              <button type="button" className="btn-link sq-repeat-fees" onClick={() => setFixed(previousBudget.toFixed(2))}>
                Allow {formatMoney(previousBudget)} once, {previous.missingAllowance ? "as estimated" : "as last time"}
              </button>}
          </>}
          <dl>
            <dt>{study ? "Known costs" : "Estimated cost"}</dt><dd>{Number.isFinite(cost) && complete ? formatMoney(cost) : "—"}</dd>
            <dt>{study ? "After costs" : "Gross profit"}</dt><dd>{Number.isFinite(cost) && complete ? formatMoney(subtotal - cost) : "—"}</dd>
            <dt>{study ? "Est. margin" : "Margin"}</dt><dd>{margin !== null && complete ? `${margin.toFixed(1)}%` : "—"}</dd>
          </dl>
          {study && !repeat && target?.unitPrice && target.unitPrice !== priced[0]?.chosen &&
            <button type="button" className="btn-link sq-reprice" onClick={() => update(0, {price: target.unitPrice})}>
              Use {formatMoney(target.unitPrice)} each for {study.targetMargin}% on this build
            </button>}
          {study && !extra && !time && <small>Excludes labor, setup and freight.</small>}
          {prior && <small>This batch needs a new engineering review.</small>}
          {repeat?.currency === "USD" && <RepeatTarget previous={previous} target={study?.targetMargin}
            entries={entries} cost={cost} totals={priced.map(p => p.total)} onPrice={(i, price, target) => {
              if (study && entries.length === 1) setChosenTarget(target);
              update(i, {price});
            }}/>}
          {priceApproval && <p className="sq-warning">Check pricing approval before offering these terms.</p>}
          {entries.some((e) => !e.part && e.description) && <small>Custom lines need a catalog item to fulfill an order.</small>}
        </CostSummary>
        </>}
        {error && <p role="alert">{error}</p>}
        <button type="submit" className="btn btn-primary" data-testid="save-standard-quote-btn" disabled={saving || !!issue}>
          {saving ? "Saving…" : reply ? "Save revised draft" : original ? "Save corrected draft" : live ? "Save and review" : serviceEstimate ? "Review estimate" : "Review sample quote"} <ArrowRight size={14}/>
        </button>
        {issue && <small className="sq-issue">{issue}</small>}
        <button type="button" className="btn-link" disabled={saving} onClick={onCancel}>Cancel</button>
      </aside>
    </form>
    </>
  );
}
