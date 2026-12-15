import { useEffect } from "react";
import { useQuery } from "@tanstack/react-query";
import { Updates } from "./Updates";
import { X } from "lucide-react";
import { bomcadApi, isTauriRuntime } from "../api/client";

/** Who made Bomcad and which version is running. */
export function AboutDialog({ onClose, busy = false }: { onClose: () => void; busy?: boolean }) {
  const status = useQuery({ queryKey: ["server-status"], queryFn: () => bomcadApi.health(), retry: false, staleTime: 60_000 });
  const version = typeof status.data?.version === "string" ? status.data.version : "";

  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") onClose();
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [onClose]);

  return (
    <div className="modal-backdrop" role="dialog" aria-modal="true" aria-label="About Bomcad" onClick={onClose}>
      <div className="modal-card about-card" onClick={(e) => e.stopPropagation()}>
        <div className="modal-header">
          <span style={{ fontWeight: 650 }}>About Bomcad</span>
          <button type="button" className="btn btn-icon btn-ghost" onClick={onClose} aria-label="Close">
            <X size={15} />
          </button>
        </div>
        <div className="modal-body about-body">
          <div className="about-name">Bomcad{version ? ` ${version}` : ""}</div>
          {isTauriRuntime() && <Updates busy={busy} />}
          <p>
            Made by Derek Bredensteiner ·{" "}
            <a href="https://derekbreden.com" target="_blank" rel="noopener noreferrer">
              derekbreden.com
            </a>
          </p>
          <p>
            <a href="https://bomcad.com" target="_blank" rel="noopener noreferrer">
              bomcad.com
            </a>
          </p>
        </div>
      </div>
    </div>
  );
}
