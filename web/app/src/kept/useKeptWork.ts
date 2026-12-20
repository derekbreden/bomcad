import { useCallback, useEffect, useRef, useState } from "react";
import { carriesWork, readWorkLink } from "./link";
import { readWorkInput } from "./open";
import { keepOpened, keepWork, keptWork, keptWorkOf } from "./store";
import type { KeptWork, WorkKind } from "./work";

export interface OpenedWork<Fields> {
  work: KeptWork<Fields>;
  /** The revision the person opened from a file or a link, to show first. */
  shown?: number;
}

/** Points this tab's address at a kept record, so reloading the page opens it again. */
function remember(id?: string) {
  const address = new URL(window.location.href);
  const hash = id ? "#" + new URLSearchParams({ open: id }) : "";
  if (address.hash === hash) return;
  address.hash = hash;
  window.history.replaceState(window.history.state, "", address);
}

function isEditingTextField(): boolean {
  const el = document.activeElement;
  if (!(el instanceof HTMLElement)) return false;
  if (el instanceof HTMLTextAreaElement) return true;
  if (el instanceof HTMLInputElement) {
    return !["button", "submit", "reset", "checkbox", "radio", "range", "file"].includes(el.type);
  }
  return el.isContentEditable;
}

async function firstWork<Fields>(kinds: readonly WorkKind<Fields>[], kind: WorkKind<Fields>, blank: () => KeptWork<Fields>) {
  const address = window.location.href;
  const incoming = carriesWork(address) ? await readWorkLink(address, kinds) : undefined;
  if (incoming) {
    const { work, shown, stored } = await keepOpened(incoming, kinds);
    if (stored) remember(work.id);
    return { opened: { work, shown }, unkept: !stored, unread: false };
  }
  const id = new URLSearchParams(window.location.hash.slice(1)).get("open");
  const work = (id ? await keptWork(id, [kind]) : undefined) ?? (await keptWorkOf(kind))[0] ?? blank();
  return { opened: { work }, unkept: false, unread: carriesWork(address) };
}

/**
 * A tool's work, kept on the device. It opens what the address carries or names, else the
 * latest record of the kind, else a blank one. `keep` saves each change in place of the copy it
 * came from; `open` reads a PDF, a kept file or a link and keeps it unless the device holds a
 * newer copy of the same work.
 */
export function useKeptWork<Fields>(kinds: readonly WorkKind<Fields>[], kind: WorkKind<Fields>, blank: () => KeptWork<Fields>) {
  const [opened, setOpened] = useState<OpenedWork<Fields>>();
  const [unkept, setUnkept] = useState(false);
  const [unread, setUnread] = useState(false);
  const setup = useRef({ kinds, kind, blank });
  const pendingRemember = useRef<{ id?: string; timer?: ReturnType<typeof setTimeout> }>({});

  const flushRemember = useCallback(() => {
    const pending = pendingRemember.current;
    if (pending.timer !== undefined) {
      clearTimeout(pending.timer);
      pending.timer = undefined;
      remember(pending.id);
    }
  }, []);

  const scheduleRemember = useCallback((id?: string) => {
    const pending = pendingRemember.current;
    if (pending.timer !== undefined) {
      clearTimeout(pending.timer);
      pending.timer = undefined;
    }
    if (!isEditingTextField()) {
      remember(id);
      return;
    }
    pending.id = id;
    pending.timer = setTimeout(() => {
      pending.timer = undefined;
      remember(pending.id);
    }, 450);
  }, []);

  useEffect(() => {
    const onFocusOut = () => {
      if (pendingRemember.current.timer !== undefined) {
        queueMicrotask(() => {
          if (!isEditingTextField()) flushRemember();
        });
      }
    };
    window.addEventListener("focusout", onFocusOut);
    return () => {
      window.removeEventListener("focusout", onFocusOut);
      flushRemember();
    };
  }, [flushRemember]);

  useEffect(() => {
    let live = true;
    const { kinds, kind, blank } = setup.current;
    void firstWork(kinds, kind, blank).then(first => {
      if (!live) return;
      setOpened(first.opened);
      setUnkept(first.unkept);
      setUnread(first.unread);
    });
    return () => { live = false; };
  }, []);

  const keep = useCallback(async (next: KeptWork<Fields>, previous?: KeptWork<Fields>) => {
    setOpened({ work: next });
    const stored = await keepWork(next, previous);
    setUnkept(!stored);
    if (stored) scheduleRemember(next.id);
    return stored;
  }, [scheduleRemember]);

  const show = useCallback((work: KeptWork<Fields>) => {
    setOpened({ work });
    setUnkept(false);
    setUnread(false);
    void keptWork(work.id, setup.current.kinds).then(found => scheduleRemember(found && work.id));
  }, [scheduleRemember]);

  const accept = useCallback(async (incoming: KeptWork<Fields>) => {
    const { work, shown, stored } = await keepOpened(incoming, setup.current.kinds);
    setOpened({ work, shown });
    setUnkept(!stored);
    setUnread(false);
    if (stored) scheduleRemember(work.id);
    return { work, shown, stored };
  }, [scheduleRemember]);

  const open = useCallback(async (input: File | string) => {
    const incoming = await readWorkInput(input, setup.current.kinds);
    if (incoming) return accept(incoming);
  }, [accept]);

  return { opened, unkept, unread, keep, show, open, accept };
}

/** Opens a PDF, a kept file or a link dropped anywhere on the page. True while one is held over it. */
export function useWorkDrop(onDrop: (input: File | string) => void) {
  const [holding, setHolding] = useState(false);
  const latest = useRef(onDrop);
  latest.current = onDrop;
  useEffect(() => {
    let depth = 0;
    const carries = (event: DragEvent) => Boolean(event.dataTransfer?.types.some(type => type === "Files" || type === "text/uri-list"));
    const enter = (event: DragEvent) => {
      if (!carries(event)) return;
      event.preventDefault();
      depth++;
      setHolding(true);
    };
    const over = (event: DragEvent) => {
      if (!carries(event)) return;
      event.preventDefault();
      if (event.dataTransfer) event.dataTransfer.dropEffect = "copy";
    };
    const leave = (event: DragEvent) => {
      if (!carries(event)) return;
      depth = Math.max(0, depth - 1);
      if (!depth) setHolding(false);
    };
    const drop = (event: DragEvent) => {
      if (!carries(event) || !event.dataTransfer) return;
      depth = 0;
      setHolding(false);
      const file = event.dataTransfer.files[0];
      const link = event.dataTransfer.getData("text/uri-list").split("\n").map(line => line.trim())
        .find(line => line && !line.startsWith("#") && carriesWork(line));
      if (!file && !link) return;
      event.preventDefault();
      latest.current(file ?? link!);
    };
    window.addEventListener("dragenter", enter);
    window.addEventListener("dragover", over);
    window.addEventListener("dragleave", leave);
    window.addEventListener("drop", drop);
    return () => {
      window.removeEventListener("dragenter", enter);
      window.removeEventListener("dragover", over);
      window.removeEventListener("dragleave", leave);
      window.removeEventListener("drop", drop);
    };
  }, []);
  return holding;
}
