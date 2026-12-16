import {
  guestSalesFile, newGuestSale, parseGuestSalesFile, salesFieldsEqual, type GuestSalesKind, type GuestSalesRecord,
} from "./guestSalesRecord";

const prefix = "bomcad:sales-document:";
const lastKey = (kind: GuestSalesKind) => "bomcad:sales-open:" + kind;

function openStoredSalesRecord(key: string): GuestSalesRecord | undefined {
  try {
    const value = localStorage.getItem(key);
    return value ? parseGuestSalesFile(value) : undefined;
  } catch {
    return undefined;
  }
}

export function readGuestSale(id: string) {
  return openStoredSalesRecord(prefix + id);
}

export function savedGuestSales(kind: GuestSalesKind) {
  const records: GuestSalesRecord[] = [];
  try {
    for (let index = 0; index < localStorage.length; index++) {
      const key = localStorage.key(index);
      if (!key?.startsWith(prefix)) continue;
      const record = openStoredSalesRecord(key);
      if (record?.kind === kind) records.push(record);
    }
  } catch {
    // Downloads still work when the browser cannot read its storage.
  }
  return records.sort((a, b) => b.updatedAt.localeCompare(a.updatedAt));
}

export function rememberOpenGuestSale(record: GuestSalesRecord) {
  const address = new URL(window.location.href);
  const opened = new URLSearchParams(address.hash.slice(1)).get("open");
  if (opened && opened !== record.id) {
    address.hash = "";
    window.history.replaceState(null, "", address);
  }
  try {
    sessionStorage.setItem(lastKey(record.kind), record.id);
  } catch {
    // Saved estimates and invoices can still be opened from the list.
  }
}

export function openRecentGuestSale(kind: GuestSalesKind) {
  try {
    const selected = new URLSearchParams(window.location.hash.slice(1)).get("open");
    const recordFromAddress = selected && readGuestSale(selected);
    if (recordFromAddress && recordFromAddress.kind === kind) return recordFromAddress;
    const id = sessionStorage.getItem(lastKey(kind));
    const record = id && readGuestSale(id);
    if (record && record.kind === kind) return record;
  } catch {
    // Start at the blank form when session storage is unavailable.
  }
  return newGuestSale(kind);
}

function sameGuestSale(a: GuestSalesRecord, b: GuestSalesRecord) {
  return a.id === b.id && a.kind === b.kind && a.sourceEstimate === b.sourceEstimate
    && a.updatedAt === b.updatedAt && salesFieldsEqual(a.draft, b.draft)
    && a.revisions.length === b.revisions.length && a.revisions.every((revision, index) => {
      const other = b.revisions[index];
      return revision.revision === other.revision && revision.savedAt === other.savedAt
        && salesFieldsEqual(revision.fields, other.fields);
    });
}

export function writeGuestSale(record: GuestSalesRecord, previous?: GuestSalesRecord): boolean {
  try {
    const key = prefix + record.id;
    const current = localStorage.getItem(key);
    const next = guestSalesFile(record);
    let shouldWrite = current !== next;
    if (current && shouldWrite && (!previous || current !== guestSalesFile(previous))) {
      const saved = parseGuestSalesFile(current);
      shouldWrite = !sameGuestSale(saved, record);
      if (shouldWrite && (!previous || !sameGuestSale(saved, previous))) return false;
    }
    if (shouldWrite) localStorage.setItem(key, next);
    rememberOpenGuestSale(record);
    return true;
  } catch {
    return false;
  }
}
