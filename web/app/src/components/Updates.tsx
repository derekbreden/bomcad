import { useServerStatus } from "../api/useServerStatus";
import { useState } from "react";
import { RefreshCw } from "lucide-react";
import { isTauriRuntime, tauriInvoke } from "../api/client";
import { listQueuedMutations } from "../offline/queue";
import { version } from "../../package.json";

export function Updates({ busy }: { busy: boolean }) {
  const native = isTauriRuntime();
  const [release, setRelease] = useState("");
  const [message, setMessage] = useState("");
  const [working, setWorking] = useState(false);
  const server = useServerStatus(!native, true);
  const fresh = server.data?.version;
  const current = native ? release : fresh && fresh !== version && server.data?.hosted ? fresh : "";
  if (!native && !current) return null;

  const upgrade = async () => {
    setWorking(true);
    setMessage("");
    try {
      if (!current) {
        const found = await tauriInvoke<string>("check_for_update");
        if (found) setRelease(found);
        else setMessage(`You have the latest version, ${version}.`);
        return;
      }
      if (busy || (await listQueuedMutations()).length) {
        setMessage("Send your waiting changes before updating.");
        return;
      }
      if (!window.confirm(`Finished saving your work? ${native ? "Install" : "Open"} Bomcad ${current} and restart now?`)) return;
      if (native) await tauriInvoke("install_update", { version: current });
      else window.location.reload();
    } catch {
      setMessage("Couldn’t update Bomcad. Check your connection and try again.");
      setRelease("");
    } finally {
      setWorking(false);
    }
  };
  return (
    <div className="release-action">
      <button type="button" className="btn" onClick={upgrade} disabled={working}>
        <RefreshCw size={13} />
        {working ? (current ? "Updating…" : "Checking…") : current
          ? `${native ? "Install" : "Refresh for"} ${current}`
          : "Check for updates"}
      </button>
      {message && <span role="status">{message}</span>}
    </div>
  );
}
