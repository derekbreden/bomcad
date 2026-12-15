// Keep the one-time code out of navigation history, saved URLs and server logs.
function readInvitation() {
  if (typeof window === "undefined") return;
  const code = new URLSearchParams(window.location.hash.slice(1)).get("access");
  if (!code) return;
  window.history.replaceState(null, "", window.location.pathname + window.location.search);
  return code;
}
export let invitation = readInvitation();
export function forgetInvitation() {
  invitation = undefined;
}
