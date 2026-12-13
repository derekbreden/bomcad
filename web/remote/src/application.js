// Each mounted application is tied to exactly one open project and grant.
// Neither the page nor its message channel receives pairing keys or an API tunnel.
const REQUEST_ID_RE = /^[A-Za-z0-9_.-]{8,128}$/;

function isPlainObject(value) {
  if (!value || typeof value !== "object" || Array.isArray(value)) return false;
  const proto = Object.getPrototypeOf(value);
  return proto === Object.prototype || proto === null;
}

function isValidRequestId(id) {
  return typeof id === "string" && REQUEST_ID_RE.test(id) && !id.includes("..");
}

export function allowsRevisions(grant) {
  if (!grant || typeof grant !== "object") return false;
  if (grant.operations !== "engineer") return false;
  if (Array.isArray(grant.plants) && grant.plants.length > 0) return false;
  if (typeof grant.revisions === "boolean") return grant.revisions;
  return !Array.isArray(grant.companies) || grant.companies.length === 0;
}

export async function pairedRequest(tunnel, project, request, active) {
  if (!active()) throw new Error("This project is no longer connected.");
  if (typeof project !== "string" || !project.trim()) throw new Error("Invalid operation.");
  if (!request || typeof request !== "object") throw new Error("Invalid operation.");
  const { method, path, body, request_id } = request;
  if (typeof method !== "string" || !["GET", "POST"].includes(method)) {
    throw new Error("Unavailable on this connection.");
  }
  if (typeof path !== "string" || !/^\/api\/[A-Za-z0-9_-]/.test(path)) {
    throw new Error("Unavailable on this connection.");
  }
  const params = { project, method, path };
  if (method === "POST") {
    if (!isPlainObject(body) || !isValidRequestId(request_id)) throw new Error("Invalid operation.");
    Object.assign(params, { body, request_id });
  }
  const result = await tunnel.call("app.request", params);
  if (!active()) throw new Error("Access changed during this request.");
  return result;
}

export function applicationAccess(tunnel, current, onChange) {
  let scope = null, grantedProject = null, generation = 0, mounted = null;
  function reset() {
    generation++;
    scope = null;
    grantedProject = null;
    mounted?.close();
    mounted = null;
    onChange(null);
  }
  async function refresh() {
    reset();
    const project = current();
    const ticket = generation;
    if (!project) return;
    try {
      const grant = await tunnel.call("app.access", { project });
      if (generation !== ticket || current() !== project) return;
      if (!grant?.operations && !(grant?.books && grant?.vault)) return;
      scope = {
        ...grant,
        books: grant.vault ? grant.books : null,
        revisions: allowsRevisions(grant),
      };
      grantedProject = project;
      onChange(scope);
    } catch {
      // Hosts predating application grants continue to serve Engineering.
    }
  }

  function open(host, area, projectName, theme, partId) {
    const project = current();
    if (!scope || !project || project !== grantedProject) return;
    if (!["operations", "books", "revisions"].includes(area)) return;
    if (area === "revisions" ? !allowsRevisions(scope) : !scope[area]) return;
    mounted?.close();
    const ticket = generation;
    const frame = document.createElement("iframe");
    frame.title = area === "revisions" ? "Bomcad · Revision requests" : "Bomcad · Paired workspace";
    frame.setAttribute("sandbox", "allow-scripts allow-downloads");
    frame.className = "bc-paired-work";
    const { port1, port2 } = new MessageChannel();
    const active = () => ticket === generation && current() === project && grantedProject === project && frame.isConnected;
    function close() {
      port1.close();
      frame.remove();
      host.inert = false;
      mounted = null;
    }
    mounted = { close };
    port1.onmessage = async ({ data }) => {
      if (!active()) return;
      if (data?.back) return close();
      try {
        if (
          area === "revisions"
          && (typeof data?.path !== "string" || !/^\/api\/engineering\/revisions(?:\?|$)/.test(data.path))
        ) {
          throw new Error("Unavailable on this connection.");
        }
        const reply = await pairedRequest(tunnel, project, data, active);
        if (active()) port1.postMessage({ id: data.id, reply });
      } catch (err) {
        if (active()) port1.postMessage({ id: data.id, error: err.message });
      }
    };
    const normalizedPartId = typeof partId === "string" && partId.trim() ? partId.trim() : undefined;
    frame.addEventListener("load", () => {
      if (active()) {
        frame.contentWindow.postMessage({ area, projectName, theme, scope, partId: normalizedPartId }, "*", [port2]);
      }
    }, { once: true });
    frame.srcdoc = PAIRED_WORKSPACE_HTML;
    host.inert = true;
    host.parentNode.appendChild(frame);
  }

  return { refresh, reset, open, get scope() { return scope; } };
}
