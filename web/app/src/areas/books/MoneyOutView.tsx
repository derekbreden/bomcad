import React, { useMemo, useState } from "react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import type { ColumnDef } from "@tanstack/react-table";
import { Download, FileUp, Printer, Receipt, Truck } from "lucide-react";
import { DataTable } from "../../components/DataTable";
import { bomcadApi } from "../../api/client";
import { DEMO_BILLS, type DemoVendorBill } from "../../data/demoWorkspace";
import { fileToBase64, formatMoney, todayIsoDate, triggerBlobDownload } from "../../lib/format";
import { useAppState } from "../../state/AppStateContext";

interface StagedReceipt {
  id: string;
  filename: string;
  mimeType: string;
  sizeBytes: number;
  base64Prefix: string;
}

interface Vendor1099Row {
  id: string;
  vendor: string;
  category: string;
  amount: string;
  boxLabel: string;
}

function extractLiveBills(raw: Record<string, unknown> | undefined): DemoVendorBill[] | null {
  if (!raw || typeof raw !== "object") return null;
  const list = Array.isArray(raw.bills) ? raw.bills : Array.isArray(raw) ? raw : null;
  if (!list) return null;
  return (list as Array<Record<string, unknown>>).map((b, idx) => {
    const st = String(b.status ?? "open").toLowerCase();
    return {
      id: String(b.bill_id ?? b.internal_bill_id ?? `BILL-${idx + 1}`),
      vendor: String(b.vendor_name ?? b.vendor_id ?? "Vendor"),
      billDate: String(b.date ?? ""),
      dueDate: String(b.due_date ?? ""),
      amount: String(b.amount ?? "0.00"),
      status: st.includes("paid") ? "Paid" : "Open",
      poRef: String(b.receipt_id ?? b.printed_reference ?? "—"),
      category: String(b.offset_account ?? "5000"),
      is1099: Boolean(b.is_1099 ?? false),
    };
  });
}

function extractLive1099(raw: Record<string, unknown> | undefined): Vendor1099Row[] | null {
  if (!raw || typeof raw !== "object") return null;
  const nec = Array.isArray(raw.nec_vendors) ? (raw.nec_vendors as Array<Record<string, unknown>>) : [];
  const misc = Array.isArray(raw.misc_rent_vendors)
    ? (raw.misc_rent_vendors as Array<Record<string, unknown>>)
    : [];
  return [...nec, ...misc].map((v, idx) => ({
    id: String(v.vendor_id ?? `V1099-${idx + 1}`),
    vendor: String(v.legal_name ?? v.vendor_id ?? "Contractor"),
    category: String(v.box_label ?? v.form_1099_type ?? "1099-NEC"),
    amount: String(v.reportable_amount ?? "0.00"),
    boxLabel: String(v.box_label ?? "1099-NEC Required"),
  }));
}

export function MoneyOutView() {
  const { activeTenant, isLiveServerConnected, authUser, inspect, pushToast, reportApiError } =
    useAppState();
  const queryClient = useQueryClient();
  const [subtab, setSubtab] = useState<"bills" | "checks" | "landed" | "1099">("bills");
  const [selectedId, setSelectedId] = useState<string | null>(null);
  const [receipts, setReceipts] = useState<StagedReceipt[]>([]);

  // Check Writer State
  const [checkPayee, setCheckPayee] = useState("Midwest Anodize & Plating LLC");
  const [checkNumber, setCheckNumber] = useState("1048");
  const [checkAmount, setCheckAmount] = useState("3850.00");
  const [checkMemo, setCheckMemo] = useState("PO-4415 Type III Hard Anodize");

  // Landed Cost State
  const [landedPo, setLandedPo] = useState("PO-4418");
  const [freightAmt, setFreightAmt] = useState("340.00");
  const [tariffAmt, setTariffAmt] = useState("185.00");

  const liveAuthed = isLiveServerConnected && Boolean(authUser);

  const billsQuery = useQuery({
    queryKey: ["books-bills", activeTenant],
    queryFn: () => bomcadApi.booksOp<Record<string, unknown>>(activeTenant, "books.bills.list", {}),
    enabled: liveAuthed,
    retry: false,
  });

  const summary1099Query = useQuery({
    queryKey: ["books-1099", activeTenant],
    queryFn: () =>
      bomcadApi.booksOp<Record<string, unknown>>(activeTenant, "books.1099.summary", {
        year: new Date().getFullYear(),
      }),
    enabled: liveAuthed,
    retry: false,
  });

  const bills = useMemo<DemoVendorBill[]>(() => {
    const live = extractLiveBills(billsQuery.data);
    if (live) return live;
    return liveAuthed ? [] : DEMO_BILLS;
  }, [billsQuery.data, liveAuthed]);

  const vendors1099 = useMemo<Vendor1099Row[]>(() => {
    const live = extractLive1099(summary1099Query.data);
    if (live) return live;
    if (liveAuthed) return [];
    return DEMO_BILLS.filter((b) => b.is1099).map((b) => ({
      id: b.id,
      vendor: b.vendor,
      category: b.category,
      amount: b.amount,
      boxLabel: "1099-NEC Required",
    }));
  }, [summary1099Query.data, liveAuthed]);

  // Proper binary receipt upload using ArrayBuffer -> base64 (NEVER file.text() on PDFs!)
  const handleReceiptUpload = async (file: File | null) => {
    if (!file) return;
    const contentBase64 = await fileToBase64(file);

    if (isLiveServerConnected) {
      try {
        await bomcadApi.booksOp(activeTenant, "books.receipts.ingest", {
          filename: file.name,
          mime_type: file.type || "application/pdf",
          content_base64: contentBase64,
        });
        await queryClient.invalidateQueries({ queryKey: ["books-bills", activeTenant] });
        setReceipts((prev) => [
          {
            id: `RCP-${Date.now().toString().slice(-5)}`,
            filename: file.name,
            mimeType: file.type || "application/pdf",
            sizeBytes: file.size,
            base64Prefix: contentBase64.slice(0, 24),
          },
          ...prev,
        ]);
        pushToast({
          tone: "ok",
          title: `Uploaded binary receipt ${file.name}`,
          detail: `${(file.size / 1024).toFixed(1)} KB ingested via books.receipts.ingest.`,
        });
      } catch (err) {
        reportApiError(`Upload receipt ${file.name}`, err);
      }
      return;
    }

    setReceipts((prev) => [
      {
        id: `RCP-${Date.now().toString().slice(-5)}`,
        filename: file.name,
        mimeType: file.type || "application/pdf",
        sizeBytes: file.size,
        base64Prefix: contentBase64.slice(0, 24),
      },
      ...prev,
    ]);
    pushToast({
      tone: "ok",
      title: `Uploaded binary receipt ${file.name}`,
      detail: `${(file.size / 1024).toFixed(1)} KB encoded cleanly via ArrayBuffer->base64.`,
    });
  };

  const handlePrintCheckPdf = async (e: React.FormEvent) => {
    e.preventDefault();
    try {
      const res = await bomcadApi.downloadCheckPdf(activeTenant, {
        check_number: checkNumber,
        date: todayIsoDate(),
        payee: checkPayee,
        amount: checkAmount,
        memo: checkMemo,
      });
      triggerBlobDownload(res.blob, res.filename);
      pushToast({ tone: "ok", title: `Downloaded 3-part Laser Check #${checkNumber} PDF` });
    } catch (err) {
      if (isLiveServerConnected) {
        reportApiError(`Generate check #${checkNumber}`, err);
      } else {
        pushToast({
          tone: "info",
          title: `Laser Voucher Check #${checkNumber} prepared (${formatMoney(checkAmount)})`,
          detail: "Local Studio Preview — connect live server to stream binary PDF.",
        });
      }
    }
  };

  const handleApplyLandedCost = async (e: React.FormEvent) => {
    e.preventDefault();
    if (isLiveServerConnected) {
      try {
        await bomcadApi.postLandedCost(activeTenant, {
          po_id: landedPo,
          freight: freightAmt,
          duty_tariff: tariffAmt,
        });
        pushToast({
          tone: "ok",
          title: `Capitalized ${formatMoney(Number(freightAmt) + Number(tariffAmt))} landed cost onto ${landedPo}`,
          detail: "Allocated proportionally across received inventory layers.",
        });
      } catch (err) {
        reportApiError(`Landed cost on ${landedPo}`, err);
      }
      return;
    }

    pushToast({
      tone: "ok",
      title: `Capitalized ${formatMoney(Number(freightAmt) + Number(tariffAmt))} landed cost onto ${landedPo}`,
      detail: "Allocated proportionally across received bar stock inventory layers.",
    });
  };

  const billColumns = useMemo<ColumnDef<DemoVendorBill, unknown>[]>(
    () => [
      { accessorKey: "id", header: "Bill ID", cell: ({ row }) => <span className="mono" style={{ fontWeight: 700 }}>{row.original.id}</span> },
      { accessorKey: "vendor", header: "Vendor" },
      { accessorKey: "poRef", header: "PO Ref", cell: ({ row }) => <span className="mono">{row.original.poRef}</span> },
      { accessorKey: "category", header: "GL Account", cell: ({ row }) => <span className="mono">{row.original.category}</span> },
      { accessorKey: "dueDate", header: "Due Date", cell: ({ row }) => <span className="mono">{row.original.dueDate}</span> },
      {
        accessorKey: "is1099",
        header: "1099",
        cell: ({ row }) =>
          row.original.is1099 ? <span className="badge badge-amber">1099-NEC</span> : <span style={{ color: "var(--text-muted)" }}>—</span>,
      },
      { accessorKey: "amount", header: "Amount", meta: { align: "right" }, cell: ({ row }) => <span className="money">{formatMoney(row.original.amount)}</span> },
      {
        accessorKey: "status",
        header: "Status",
        cell: ({ row }) => (
          <span className={`badge ${row.original.status === "Paid" ? "badge-green" : "badge-orange"}`}>
            {row.original.status}
          </span>
        ),
      },
    ],
    [],
  );

  return (
    <>
      <div className="view-header">
        <div>
          <h1 className="view-title">Money Out — Bills, Receipts, Checks & 1099s</h1>
          <p className="view-subtitle">
            Vendor bills, binary PDF/photo receipt ingestion, 3-part laser check printing, landed cost capitalization, and 1099-NEC tracking.
          </p>
        </div>
        <div className="view-actions">
          <label className="btn btn-primary" style={{ cursor: "pointer" }} data-testid="binary-receipt-upload">
            <FileUp size={13} />
            <span>Upload Binary Receipt (PDF/JPG/PNG)</span>
            <input
              type="file"
              accept="application/pdf,image/*"
              hidden
              onChange={(e) => void handleReceiptUpload(e.target.files?.[0] ?? null)}
            />
          </label>
        </div>
      </div>

      <div className="subtabs" role="tablist">
        <button type="button" className={`subtab${subtab === "bills" ? " active" : ""}`} onClick={() => setSubtab("bills")}>
          <Receipt size={13} />
          <span>Bills & Receipts ({bills.length})</span>
        </button>
        <button type="button" className={`subtab${subtab === "checks" ? " active" : ""}`} onClick={() => setSubtab("checks")}>
          <Printer size={13} />
          <span>Checks & Laser PDF</span>
        </button>
        <button type="button" className={`subtab${subtab === "landed" ? " active" : ""}`} onClick={() => setSubtab("landed")}>
          <Truck size={13} />
          <span>POs & Landed Cost</span>
        </button>
        <button type="button" className={`subtab${subtab === "1099" ? " active" : ""}`} onClick={() => setSubtab("1099")}>
          <Download size={13} />
          <span>1099-NEC Summary ({vendors1099.length})</span>
        </button>
      </div>

      {subtab === "bills" && (
        <>
          {receipts.length > 0 && (
            <div className="banner banner-ok">
              <div>
                <strong>{receipts.length} binary receipt(s) ingested via ArrayBuffer → Base64</strong>
                <div className="mono" style={{ fontSize: "var(--text-xs)" }}>
                  Latest: {receipts[0].filename} ({receipts[0].mimeType}, {receipts[0].sizeBytes} bytes, b64: {receipts[0].base64Prefix}…)
                </div>
              </div>
            </div>
          )}
          <div className="card">
            <div className="card-header">
              <h2 className="card-title">Accounts Payable (GL 2000)</h2>
            </div>
            <DataTable
              data={bills}
              columns={billColumns}
              getRowId={(r) => r.id}
              selectedId={selectedId}
              onSelectRow={(bill) => {
                setSelectedId(bill.id);
                inspect({
                  id: bill.id,
                  kind: "Vendor Bill",
                  area: "books",
                  title: bill.vendor,
                  status: { label: bill.status, tone: bill.status === "Paid" ? "green" : "orange" },
                  deepLink: `bomcad://${activeTenant}/books/bills/${bill.id}`,
                  sections: [
                    {
                      title: "Payable Details",
                      items: [
                        { label: "Amount", value: formatMoney(bill.amount), mono: true },
                        { label: "GL Expense / Asset", value: bill.category, mono: true },
                        { label: "PO Reference", value: bill.poRef, mono: true },
                        { label: "1099-NEC Reportable", value: bill.is1099 ? "Yes" : "No" },
                        { label: "Due Date", value: bill.dueDate, mono: true },
                      ],
                    },
                  ],
                });
              }}
              searchPlaceholder="Search vendor bills…"
            />
          </div>
        </>
      )}

      {subtab === "checks" && (
        <form className="card" onSubmit={handlePrintCheckPdf}>
          <div className="card-header">
            <h2 className="card-title">
              <Printer size={14} />
              <span>3-Part US Letter Laser Voucher Check Generator</span>
            </h2>
            <span className="badge badge-teal mono">Check #{checkNumber}</span>
          </div>
          <div className="card-body" style={{ display: "flex", flexDirection: "column", gap: 12 }}>
            <div className="form-grid">
              <div className="field">
                <label htmlFor="chk-num">Check #</label>
                <input id="chk-num" className="input mono" value={checkNumber} onChange={(e) => setCheckNumber(e.target.value)} />
              </div>
              <div className="field">
                <label htmlFor="chk-payee">Pay to the Order Of</label>
                <input id="chk-payee" className="input" value={checkPayee} onChange={(e) => setCheckPayee(e.target.value)} />
              </div>
              <div className="field">
                <label htmlFor="chk-amt">Amount ($)</label>
                <input id="chk-amt" className="input mono num" value={checkAmount} onChange={(e) => setCheckAmount(e.target.value)} />
              </div>
              <div className="field">
                <label htmlFor="chk-memo">Memo</label>
                <input id="chk-memo" className="input" value={checkMemo} onChange={(e) => setCheckMemo(e.target.value)} />
              </div>
            </div>
            <div>
              <button type="submit" className="btn btn-primary">
                <Printer size={13} />
                <span>Generate & Download Check PDF</span>
              </button>
            </div>
          </div>
        </form>
      )}

      {subtab === "landed" && (
        <form className="card" onSubmit={handleApplyLandedCost}>
          <div className="card-header">
            <h2 className="card-title">Purchase Order Landed Cost Capitalization</h2>
          </div>
          <div className="card-body" style={{ display: "flex", flexDirection: "column", gap: 12 }}>
            <div className="form-grid">
              <div className="field">
                <label htmlFor="lc-po">Purchase Order</label>
                <input id="lc-po" className="input mono" value={landedPo} onChange={(e) => setLandedPo(e.target.value)} />
              </div>
              <div className="field">
                <label htmlFor="lc-freight">Freight & Brokerage ($)</label>
                <input id="lc-freight" className="input mono num" value={freightAmt} onChange={(e) => setFreightAmt(e.target.value)} />
              </div>
              <div className="field">
                <label htmlFor="lc-tariff">Customs Duty / Tariff ($)</label>
                <input id="lc-tariff" className="input mono num" value={tariffAmt} onChange={(e) => setTariffAmt(e.target.value)} />
              </div>
            </div>
            <div>
              <button type="submit" className="btn btn-primary">Capitalize onto Inventory Layers</button>
            </div>
          </div>
        </form>
      )}

      {subtab === "1099" && (
        <div className="card">
          <div className="card-header">
            <h2 className="card-title">IRS 1099-NEC Reportable Contractors (≥ $600 Threshold)</h2>
          </div>
          <div className="table-wrap">
            <table className="data-table">
              <thead>
                <tr>
                  <th>Vendor</th>
                  <th>Category</th>
                  <th className="align-right">YTD Reportable</th>
                  <th>Filing Status</th>
                </tr>
              </thead>
              <tbody>
                {vendors1099.length === 0 ? (
                  <tr>
                    <td colSpan={4} style={{ textAlign: "center", color: "var(--text-muted)", padding: 16 }}>
                      No reportable 1099 contractors recorded for this tax year.
                    </td>
                  </tr>
                ) : (
                  vendors1099.map((v) => (
                    <tr key={v.id}>
                      <td style={{ fontWeight: 600 }}>{v.vendor}</td>
                      <td className="mono">{v.category}</td>
                      <td className="align-right money">{formatMoney(v.amount)}</td>
                      <td><span className="badge badge-amber">{v.boxLabel}</span></td>
                    </tr>
                  ))
                )}
              </tbody>
            </table>
          </div>
        </div>
      )}
    </>
  );
}
