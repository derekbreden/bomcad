import { readWork, workFile, workLimit, type KeptWork, type WorkKind } from "./work";

/**
 * Links that carry kept work. The record rides in the address after `#`, compressed and
 * base64url-encoded, so it opens in the tool that made it without reaching any server.
 */

const parameter = "work";
const audienceParameter = "for";
const customerAudience = "customer";

/** Where the tool pages live: beside this page on the site, or bomcad.com from anywhere else. */
function siteRoot() {
  const assets = document.documentElement.dataset.toolAssets;
  return assets ? new URL(assets + "../", window.location.href) : new URL("https://bomcad.com/");
}

async function transform(bytes: Uint8Array, stream: CompressionStream | DecompressionStream) {
  const writer = stream.writable.getWriter();
  void writer.write(bytes as Uint8Array<ArrayBuffer>).then(() => writer.close()).catch(() => undefined);
  const reader = stream.readable.getReader();
  const chunks: Uint8Array[] = [];
  let length = 0;
  for (;;) {
    const { done, value } = await reader.read();
    if (done) break;
    length += value.length;
    if (length > workLimit) {
      await reader.cancel();
      throw new Error("This link holds more than one record.");
    }
    chunks.push(value);
  }
  const joined = new Uint8Array(length);
  chunks.reduce((offset, chunk) => (joined.set(chunk, offset), offset + chunk.length), 0);
  return joined;
}

function toBase64Url(bytes: Uint8Array) {
  let binary = "";
  for (let i = 0; i < bytes.length; i += 0x8000) binary += String.fromCharCode(...bytes.subarray(i, i + 0x8000));
  return btoa(binary).replace(/\+/g, "-").replace(/\//g, "_").replace(/=+$/, "");
}

function fromBase64Url(text: string) {
  const binary = atob(text.replace(/-/g, "+").replace(/_/g, "/"));
  return Uint8Array.from(binary, character => character.charCodeAt(0));
}

/**
 * The link that opens this record, history and all, in the tool that made it. Compression keeps
 * earlier revisions nearly free, so a ten-line estimate with three revisions takes about 800
 * characters.
 */
export async function workLink<Fields>(kind: WorkKind<Fields>, work: KeptWork<Fields>) {
  const packed = await transform(new TextEncoder().encode(workFile(work)), new CompressionStream("deflate-raw"));
  const url = new URL(kind.page, siteRoot());
  url.hash = parameter + "=" + toBase64Url(packed);
  return url.href;
}

/** The link for a customer to read and respond to an estimate or invoice without seller editing controls. */
export async function customerWorkLink<Fields>(kind: WorkKind<Fields>, work: KeptWork<Fields>) {
  const url = new URL(await workLink(kind, work));
  url.hash += `&${audienceParameter}=${customerAudience}`;
  return url.href;
}

/** Whether an address carries a customer-facing view link. */
export function isCustomerWorkLink(href: string) {
  try {
    const params = new URLSearchParams(new URL(href).hash.slice(1));
    return params.has(parameter) && params.get(audienceParameter) === customerAudience;
  } catch {
    return false;
  }
}

/** Whether an address carries a record, before reading it. */
export function carriesWork(href: string) {
  try {
    return new URLSearchParams(new URL(href).hash.slice(1)).has(parameter);
  } catch {
    return false;
  }
}

/** The record a link carries, or undefined when it carries none of these kinds. */
export async function readWorkLink<Fields>(href: string, kinds: readonly WorkKind<Fields>[]) {
  try {
    const payload = new URLSearchParams(new URL(href).hash.slice(1)).get(parameter);
    if (!payload || !/^[A-Za-z0-9_-]+$/.test(payload)) return;
    const text = new TextDecoder().decode(await transform(fromBase64Url(payload), new DecompressionStream("deflate-raw")));
    return readWork(JSON.parse(text), kinds);
  } catch {
    return;
  }
}
