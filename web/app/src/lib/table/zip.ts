/** The files inside a ZIP archive by path, each inflated only when it is read. */
export type Archive = Map<string, () => Promise<Uint8Array>>;

export const damagedWorkbook = "Couldn’t read this workbook. Save it again as Excel (.xlsx) or CSV and choose it.";

const unset = 0xffffffff;

export function unzip(bytes: Uint8Array<ArrayBuffer>): Archive {
  const view = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
  const end = directoryEnd(view);
  let count = view.getUint16(end + 10, true);
  let at = view.getUint32(end + 16, true);
  if (at === unset || count === 0xffff) {
    const locator = end - 20;
    if (locator < 0 || view.getUint32(locator, true) !== 0x07064b50) throw new Error(damagedWorkbook);
    const record = Number(view.getBigUint64(locator + 8, true));
    count = Number(view.getBigUint64(record + 32, true));
    at = Number(view.getBigUint64(record + 48, true));
  }
  const names = new TextDecoder();
  const files: Archive = new Map();
  for (let i = 0; i < count; i++) {
    if (view.getUint32(at, true) !== 0x02014b50) throw new Error(damagedWorkbook);
    const flags = view.getUint16(at + 8, true);
    const method = view.getUint16(at + 10, true);
    const nameLength = view.getUint16(at + 28, true);
    const extraLength = view.getUint16(at + 30, true);
    const name = names.decode(bytes.subarray(at + 46, at + 46 + nameLength));
    let size = view.getUint32(at + 20, true);
    let local = view.getUint32(at + 42, true);
    if (size === unset || local === unset) {
      for (let extra = at + 46 + nameLength; extra + 4 <= at + 46 + nameLength + extraLength;) {
        const length = view.getUint16(extra + 2, true);
        if (view.getUint16(extra, true) === 1) {
          let field = extra + 4 + (view.getUint32(at + 24, true) === unset ? 8 : 0);
          if (size === unset) { size = Number(view.getBigUint64(field, true)); field += 8; }
          if (local === unset) local = Number(view.getBigUint64(field, true));
        }
        extra += 4 + length;
      }
    }
    at += 46 + nameLength + extraLength + view.getUint16(at + 32, true);
    if (name.endsWith("/")) continue;
    files.set(name.replaceAll("\\", "/").replace(/^\//, ""), async () => {
      if (flags & 1 || view.getUint32(local, true) !== 0x04034b50) throw new Error(damagedWorkbook);
      const start = local + 30 + view.getUint16(local + 26, true) + view.getUint16(local + 28, true);
      const data = bytes.subarray(start, start + size);
      if (method === 0) return data;
      if (method === 8) return inflate(data);
      throw new Error(damagedWorkbook);
    });
  }
  return files;
}

function directoryEnd(view: DataView) {
  for (let at = view.byteLength - 22; at >= Math.max(0, view.byteLength - 22 - 0xffff); at--) {
    if (view.getUint32(at, true) === 0x06054b50) return at;
  }
  throw new Error(damagedWorkbook);
}

async function inflate(data: Uint8Array<ArrayBuffer>) {
  const chunks: Uint8Array[] = [];
  const reader = new ReadableStream<BufferSource>({ start(stream) { stream.enqueue(data); stream.close(); } })
    .pipeThrough(new DecompressionStream("deflate-raw")).getReader();
  try {
    for (let next = await reader.read(); !next.done; next = await reader.read()) chunks.push(next.value);
  } catch {
    throw new Error(damagedWorkbook);
  }
  const out = new Uint8Array(chunks.reduce((sum, chunk) => sum + chunk.length, 0));
  chunks.reduce((offset, chunk) => (out.set(chunk, offset), offset + chunk.length), 0);
  return out;
}
