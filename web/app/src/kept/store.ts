import { newerWork, readWork, sameFields, type KeptWork, type WorkKind } from "./work";

/**
 * The device's keep: every record of kept work, of every kind, in one IndexedDB store, one
 * record per number. A write names the copy it replaces, so a change made in another tab is
 * never overwritten.
 */

const databaseName = "bomcad-kept";
const storeName = "work";
let connection: Promise<IDBDatabase> | undefined;
let persistenceAsked = false;

function database() {
  connection ??= new Promise<IDBDatabase>((resolve, reject) => {
    if (typeof indexedDB === "undefined") {
      reject(new Error("This browser can’t keep work on the device."));
      return;
    }
    const request = indexedDB.open(databaseName, 1);
    request.onupgradeneeded = () => {
      request.result.createObjectStore(storeName, { keyPath: "id" }).createIndex("kind", "kind");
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

async function read<T>(get: (store: IDBObjectStore) => IDBRequest<T>) {
  const db = await database();
  return new Promise<T>((resolve, reject) => {
    const request = get(db.transaction(storeName, "readonly").objectStore(storeName));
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
