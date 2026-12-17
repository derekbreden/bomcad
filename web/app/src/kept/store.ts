import { sha256Hex } from "../../../viewer/digest.js";
import { newerWork, readWork, sameFields, type KeptWork, type WorkKind } from "./work";

/**
 * The device's keep: every record of kept work, of every kind, in one IndexedDB store, one
 * record per number. A write names the copy it replaces, so a change made in another tab is
 * never overwritten. Beside the records, the device keeps the few files records refer to and
 * don't carry, such as the model a fit check measured, by their SHA-256.
 */

const databaseName = "bomcad-kept";
const storeName = "work";
const filesName = "files";
/** How many referred-to files the device keeps, the latest first. */
const fileLimit = 10;
let connection: Promise<IDBDatabase> | undefined;
let persistenceAsked = false;

function database() {
  connection ??= new Promise<IDBDatabase>((resolve, reject) => {
    if (typeof indexedDB === "undefined") {
      reject(new Error("This browser can’t keep work on the device."));
      return;
    }
    const request = indexedDB.open(databaseName, 2);
    request.onupgradeneeded = event => {
      if (event.oldVersion < 1) request.result.createObjectStore(storeName, { keyPath: "id" }).createIndex("kind", "kind");
      if (event.oldVersion < 2) request.result.createObjectStore(filesName, { keyPath: "digest" }).createIndex("keptAt", "keptAt");
    };
    request.onsuccess = () => {
      const db = request.result;
      db.onversionchange = () => {
        db.close();
        connection = undefined;
      };
      resolve(db);
    };
    request.onerror = () => reject(request.error ?? new Error("This browser couldn’t open the work it keeps."));
  }).catch(error => {
    connection = undefined;
    throw error;
  });
  return connection;
}

async function read<T>(get: (store: IDBObjectStore) => IDBRequest<T>, name = storeName) {
  const db = await database();
  return new Promise<T>((resolve, reject) => {
    const request = get(db.transaction(name, "readonly").objectStore(name));
    request.onsuccess = () => resolve(request.result);
    request.onerror = () => reject(request.error);
  });
}

/** One kept record, if the device has it as one of these kinds. */
export async function keptWork<Fields>(id: string, kinds: readonly WorkKind<Fields>[]) {
  try {
    return readWork(await read(store => store.get(id)), kinds);
  } catch {
    return undefined;
  }
}

/** Every kept record of a kind, the latest change first. */
export async function keptWorkOf<Fields>(kind: WorkKind<Fields>) {
  try {
    const values = await read(store => store.index("kind").getAll(kind.name));
    return values.flatMap(value => readWork(value, [kind]) ?? [])
      .sort((a, b) => b.updatedAt.localeCompare(a.updatedAt));
  } catch {
    return [];
  }
}

/**
 * Keeps a record in place of the copy it was made from. Returns false when the device holds a
 * different copy than `previous`, or can't keep work at all.
 */
export async function keepWork<Fields>(work: KeptWork<Fields>, previous?: KeptWork<Fields>) {
  try {
    const db = await database();
    const kept = await new Promise<boolean>((resolve, reject) => {
      const transaction = db.transaction(storeName, "readwrite");
      const store = transaction.objectStore(storeName);
      let written = true;
      const current = store.get(work.id);
      current.onsuccess = () => {
        const stored: unknown = current.result;
        if (stored === undefined || !sameFields(stored, work)) {
          if (stored !== undefined && !(previous && sameFields(stored, previous))) written = false;
          else store.put(work);
        }
      };
      transaction.oncomplete = () => resolve(written);
      transaction.onerror = () => reject(transaction.error);
      transaction.onabort = () => reject(transaction.error);
    });
    if (kept && !persistenceAsked) {
      persistenceAsked = true;
      void navigator.storage?.persist?.().catch(() => false);
    }
    return kept;
  } catch {
    return false;
  }
}

/** Lets go of a record the device no longer needs to keep, such as work a workspace took in. */
export async function forgetWork(id: string) {
  try {
    const db = await database();
    await new Promise<void>((resolve, reject) => {
      const transaction = db.transaction(storeName, "readwrite");
      transaction.objectStore(storeName).delete(id);
      transaction.oncomplete = () => resolve();
      transaction.onerror = () => reject(transaction.error);
    });
  } catch {
    // Nothing kept, nothing to let go of.
  }
}

/**
 * Keeps a record someone opened from a file or a link, unless the device holds a newer copy of
 * the same work. Returns the record to show, and the revision they opened when it has that one.
 */
export async function keepOpened<Fields>(incoming: KeptWork<Fields>, kinds: readonly WorkKind<Fields>[]) {
  const kept = await keptWork(incoming.id, kinds);
  const work = kept ? newerWork(kept, incoming) : incoming;
  const stored = kept && sameFields(kept, work) ? true : await keepWork(work, kept);
  const opened = incoming.revisions.at(-1);
  const shown = opened && work.revisions.some(entry => sameFields(entry, opened)) ? opened.revision : undefined;
  return { work, shown, stored };
}

interface KeptFile {
  digest: string;
  name: string;
  type: string;
  bytes: ArrayBuffer;
  keptAt: string;
}

/** The SHA-256 of a file's bytes, lowercase hex: how a record names a file it refers to. */
export async function fileDigest(file: Blob) {
  return sha256Hex(await file.arrayBuffer());
}

/**
 * Keeps a file a record refers to, by its digest, and lets go of the oldest beyond the latest
 * ten. Resolves to the digest, whether or not the device could keep the file.
 */
export async function keepFile(file: File) {
  const bytes = await file.arrayBuffer();
  const digest = await sha256Hex(bytes);
  try {
    const db = await database();
    await new Promise<void>((resolve, reject) => {
      const transaction = db.transaction(filesName, "readwrite");
      const files = transaction.objectStore(filesName);
      const kept: KeptFile = { digest, name: file.name, type: file.type, bytes, keptAt: new Date().toISOString() };
      files.put(kept);
      const older = files.index("keptAt").openKeyCursor(null, "prev");
      let seen = 0;
      older.onsuccess = () => {
        const cursor = older.result;
        if (!cursor) return;
        if (++seen > fileLimit) files.delete(cursor.primaryKey);
        cursor.continue();
      };
      transaction.oncomplete = () => resolve();
      transaction.onerror = () => reject(transaction.error);
    });
  } catch {
    // The record still names the file; the person can choose it again.
  }
  return digest;
}

/** A file the device keeps, by its digest, or undefined when it doesn't hold it. */
export async function keptFile(digest: string) {
  try {
    const kept = await read<KeptFile | undefined>(store => store.get(digest), filesName);
    return kept && new File([kept.bytes], kept.name, { type: kept.type });
  } catch {
    return undefined;
  }
}
