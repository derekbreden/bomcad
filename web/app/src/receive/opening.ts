const opening = "bomcad:receive-work";

/** Opens the drawer that brings work into this workspace, ready to choose a file or paste a link. */
export function openReceiver() {
  window.dispatchEvent(new CustomEvent(opening));
}

export function onReceiverOpened(listener: () => void) {
  window.addEventListener(opening, listener);
  return () => window.removeEventListener(opening, listener);
}
