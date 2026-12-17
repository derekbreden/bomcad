import { todayIsoDate } from "../lib/format";
import starts from "../lib/starts.json";

/**
 * Kept work: the one record format for anything a person makes without an account. A record
 * names its kind, carries its number, the revisions the person reviewed and the draft they are
 * writing. The same record is kept on the device, carried in a link, a QR code and a PDF, and
 * brought into a workspace.
 */

export const workFormat = "bomcad-work";

/** The most a record may hold, in bytes of JSON, wherever it travels. */
export const workLimit = 1_000_000;

export interface WorkRevision<Fields> {
  revision: number;
  savedAt: string;
  fields: Fields;
}

export interface KeptWork<Fields> {
  format: typeof workFormat;
  kind: string;
  id: string;
  /** The number of the record this one started from, such as the estimate an invoice bills. */
  from?: string;
  updatedAt: string;
  draft: Fields;
  /** Revisions 1, 2, 3 and on, as the person reviewed them. */
  revisions: WorkRevision<Fields>[];
}

/** Everything the layer needs to know about one kind of work. A tool declares each of its kinds once. */
export interface WorkKind<Fields> {
  /** Written in each record. */
  name: string;
  /** What a person calls one, in a sentence: "estimate". */
  noun: string;
  /** The start of each number: "EST" makes EST-20261216-1A2B3C4D. */
  prefix: string;
  /** The tool page that opens it, from the site's root: "quoting-software/". */
  page: string;
  /** Where it lives in a workspace: the id of a starting point in lib/starts.json, such as "capex". */
  arena: string;
  /** The kind a record of this kind can start from. */
  from?: WorkKind<unknown>;
  /** What a person calls one piece of this work in a list or a heading, such as its job and customer. */
  title(fields: Fields): string;
  /** The fields read from a stored or carried value, or undefined when they don't fit this kind. */
  fields(value: unknown): Fields | undefined;
  /** What keeps the fields from becoming a revision, or "" when they can. */
  problem(fields: Fields): string;
  /** The fields as a revision keeps them. */
  revised(fields: Fields): Fields;
}

export function declareKind<Fields>(kind: WorkKind<Fields>): WorkKind<Fields> {
  if (!/^[A-Z]{2,5}$/.test(kind.prefix) || !/^[a-z]+(-[a-z]+)*$/.test(kind.name) || !kind.page.endsWith("/")
    || !starts.some(start => start.id === kind.arena)) {
    throw new Error(`The ${kind.name} kind needs a name, a prefix of capital letters, a page and an arena.`);
  }
  return kind;
}

function object(value: unknown): Record<string, unknown> | undefined {
  return value !== null && typeof value === "object" && !Array.isArray(value) ? value as Record<string, unknown> : undefined;
}

const timestamp = (value: unknown): value is string => typeof value === "string"
  && /^\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}\.\d{3}Z$/.test(value) && Number.isFinite(Date.parse(value));

const numbered = (value: unknown, prefix: string): value is string => typeof value === "string"
  && new RegExp(`^${prefix}-\\d{8}-[0-9A-F]{8}$`).test(value);

/** Whether two JSON values hold the same data, whatever order their keys are in. */
export function sameFields(a: unknown, b: unknown): boolean {
  if (a === b) return true;
  if (Array.isArray(a)) return Array.isArray(b) && a.length === b.length && a.every((value, index) => sameFields(value, b[index]));
  const left = object(a);
  const right = object(b);
  if (!left || !right) return false;
  const keys = Object.keys(left);
  return keys.length === Object.keys(right).length && keys.every(key => Object.hasOwn(right, key) && sameFields(left[key], right[key]));
}

export function newWork<Fields>(kind: WorkKind<Fields>, draft: Fields, from?: KeptWork<unknown>): KeptWork<Fields> {
  const suffix = crypto.getRandomValues(new Uint32Array(1))[0].toString(16).toUpperCase().padStart(8, "0");
  return {
    format: workFormat,
    kind: kind.name,
    id: `${kind.prefix}-${todayIsoDate().replaceAll("-", "")}-${suffix}`,
    ...(from && { from: from.id }),
    updatedAt: new Date().toISOString(),
    draft,
    revisions: [],
  };
}

export const latestRevision = <Fields>(work: KeptWork<Fields>) => work.revisions.at(-1);

/** The draft as the next revision, or the same record when it matches the latest revision. */
export function reviseWork<Fields>(kind: WorkKind<Fields>, work: KeptWork<Fields>): KeptWork<Fields> {
  const problem = kind.problem(work.draft);
  if (problem) throw new Error(problem);
  const latest = latestRevision(work);
  if (latest && sameFields(latest.fields, work.draft)) return work;
  const savedAt = new Date().toISOString();
  const fields = kind.revised(work.draft);
  return {
    ...work,
    draft: fields,
    updatedAt: savedAt,
    revisions: [...work.revisions, { revision: (latest?.revision ?? 0) + 1, savedAt, fields }],
  };
}

export const findRevision = <Fields>(work: KeptWork<Fields>, revision: number) =>
  work.revisions.find(entry => entry.revision === revision);

/** The record as it stood when a revision was reviewed: the paper of that revision carries this. */
export function workAt<Fields>(work: KeptWork<Fields>, revision: number): KeptWork<Fields> {
  const index = work.revisions.findIndex(entry => entry.revision === revision);
  if (index < 0) return work;
  const { fields, savedAt } = work.revisions[index];
  return { ...work, draft: fields, updatedAt: savedAt, revisions: work.revisions.slice(0, index + 1) };
}

/** Reads a record of one of the kinds, checking every part, or undefined when it isn't one. */
export function readWork<Fields>(value: unknown, kinds: readonly WorkKind<Fields>[]): KeptWork<Fields> | undefined {
  const record = object(value);
  const kind = record?.format === workFormat ? kinds.find(candidate => candidate.name === record.kind) : undefined;
  if (!record || !kind) return;
  const { id, from, updatedAt, draft, revisions } = record;
  if (!numbered(id, kind.prefix) || !timestamp(updatedAt) || !Array.isArray(revisions)) return;
  if (from !== undefined && !(kind.from && numbered(from, kind.from.prefix))) return;
  const fields = kind.fields(draft);
  if (!fields) return;
  const history: WorkRevision<Fields>[] = [];
  for (const entry of revisions) {
    const row = object(entry);
    const reviewed = row && kind.fields(row.fields);
    if (!row || !reviewed || row.revision !== history.length + 1 || !timestamp(row.savedAt) || kind.problem(reviewed)) return;
    history.push({ revision: history.length + 1, savedAt: row.savedAt, fields: reviewed });
  }
  return { format: workFormat, kind: kind.name, id, ...(from !== undefined && { from }), updatedAt, draft: fields, revisions: history };
}

/** The record as a file holds it. */
export const workFile = <Fields>(work: KeptWork<Fields>) => JSON.stringify(work);

/**
 * Which of two copies of the same work to keep, such as the device's and a PDF's: the one with
 * the later revision, or the later change when both reach the same revision.
 */
export function newerWork<Fields>(kept: KeptWork<Fields>, incoming: KeptWork<Fields>): KeptWork<Fields> {
  const last = (work: KeptWork<Fields>) => work.revisions.length;
  return last(incoming) > last(kept) || (last(incoming) === last(kept) && incoming.updatedAt > kept.updatedAt)
    ? incoming : kept;
}
