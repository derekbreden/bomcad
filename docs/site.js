const menu = document.querySelector(".trial");
if (menu) {
  for (const event of ["click", "focusin"]) {
    document.addEventListener(event, e => {
      if (!menu.contains(e.target)) menu.open = false;
    });
  }
  menu.addEventListener("keydown", e => {
    if (e.key === "Escape") {
      menu.open = false;
      menu.querySelector("summary").focus();
    }
  });
}

document.addEventListener("submit", event => {
  const form = event.target;
  if (!(form instanceof HTMLFormElement) || !form.dataset.workspaceRoute) return;
  event.preventDefault();
  const status = form.querySelector("[role='status']");
  try {
    const address = form.elements.address.value.trim();
    const destination = new URL(address.includes("://") ? address : "https://" + address);
    const local = ["localhost", "127.0.0.1", "[::1]"].includes(destination.hostname);
    if ((destination.protocol !== "https:" && !(local && destination.protocol === "http:")) ||
        destination.username || destination.password) throw new Error();
    const access = new URLSearchParams(destination.hash.slice(1)).get("access");
    const issue = form.dataset.workspaceRoute.split("?")[0] === "work/issues" &&
      /^#work\/issues\/([A-Z][A-Z0-9]{1,9})-\d+\?project=\1$/.test(destination.hash)
      ? destination.hash : "";
    const tenant = destination.searchParams.get("tenant");
    destination.search = new URLSearchParams({ route: form.dataset.workspaceRoute });
    if (form.dataset.workspaceStart) {
      destination.searchParams.set("start", form.dataset.workspaceStart);
      destination.searchParams.set("studio", form.dataset.workspaceStudio);
    }
    if (tenant) destination.searchParams.set("tenant", tenant);
    destination.hash = access ? new URLSearchParams({ access }).toString() : issue;
    window.location.assign(destination);
  } catch {
    status.textContent = "Enter the HTTPS address for your Bomcad workspace.";
  }
});
