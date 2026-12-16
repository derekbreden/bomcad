import { afterEach, describe, expect, it, vi } from "vitest";
import { act, screen, waitFor } from "@testing-library/react";
import { recordRoute } from "../../lib/records";
import { emitNavHints } from "../../lib/navHints";
import { jsonResp, renderLive } from "../../test/liveView";
import { findItemForSolid } from "./partFiles";
import type { TenantFileMeta } from "../../types/domain";
import { PartsStageView } from "./PartsStageView";

afterEach(() => {
  vi.restoreAllMocks();
  localStorage.clear();
  sessionStorage.clear();
});

describe("Parts & 3D opens the part a record link names", () => {
  it("selects the part, and a drawing's owning part with its vault, when another screen opens them", async () => {
    vi.spyOn(globalThis, "fetch").mockImplementation(async (input) => {
      const url = new URL(String(input), "http://localhost");
      if (url.pathname.endsWith("/master/items")) {
        return jsonResp({
          ok: true,
          data: {
            items: [
              { id: "PRT-A", version: 1, archived: false, data: { id: "PRT-A", sku: "PRT-A", name: "Valve body", kind: "manufactured" } },
              { id: "PRT-B", version: 1, archived: false, data: { id: "PRT-B", sku: "PRT-B", name: "Spool core", kind: "manufactured" } },
            ],
          },
        });
      }
      if (url.pathname.endsWith("/files")) {
        return jsonResp({
          ok: true,
          data: {
            files: [
              {
                file_id: "FILE-DWG-B",
                filename: "spool-core.pdf",
                mime_type: "application/pdf",
                size_bytes: 1024,
                sha256: "3".repeat(32),
                url: "/api/tenants/ridgeway-cnc/files/FILE-DWG-B",
                linked_entity_kind: "drawing",
                linked_entity_id: "PRT-B",
                doc_number: "DWG-PRT-B",
                pdm_state: "released",
                revision: "A",
              },
            ],
          },
        });
      }
      if (url.pathname.endsWith("/master/boms")) return jsonResp({ ok: true, data: { items: [] } });
      if (url.pathname.endsWith("/ledger/stock")) return jsonResp({ ok: true, data: { positions: [] } });
      return jsonResp({ ok: true, data: {} });
    });

    renderLive("ridgeway-cnc", "cnc_job_shop", <PartsStageView />);
    await screen.findByTestId("rail-part-PRT-B");
    expect(screen.getByRole("heading", { level: 1 })).toHaveTextContent("PRT-A");

    act(() => emitNavHints(recordRoute("part", "PRT-B")!.hints));
    await waitFor(() => expect(screen.getByRole("heading", { level: 1 })).toHaveTextContent("PRT-B"));

    act(() => emitNavHints({ "bomcad.parts.focusPartId": "PRT-A" }));
    await waitFor(() => expect(screen.getByRole("heading", { level: 1 })).toHaveTextContent("PRT-A"));

    act(() => emitNavHints(recordRoute("drawing", "DWG-PRT-B")!.hints));
    await waitFor(() => expect(screen.getByRole("heading", { level: 1 })).toHaveTextContent("PRT-B"));
    expect(screen.getByTestId("studio-tab-vault")).toHaveAttribute("aria-selected", "true");
  });
});

it("shows the picked solid’s own BOM item only when the file and saved geometry both match", () => {
  const file = { file_id: "FILE-1", sha256: "digest" } as TenantFileMeta;
  const part = { cadPartId: "SP-ENC-01", cadSha256: "digest", cadFileName: "FILE-1" };
  const parts = [{ ...part, cadPartId: "SP-ENC" }, part];
  expect(findItemForSolid(parts, file, "SP-ENC-01 Housing")).toBe(part);
  expect(findItemForSolid(parts, file, "SP-ENC-01")).toBe(part);
  expect(findItemForSolid(parts, file, "SP-ENC-010 Housing")).toBeUndefined();
  expect(findItemForSolid(parts, { ...file, sha256: "new" }, "SP-ENC-01 Housing")).toBeUndefined();
  expect(findItemForSolid(parts, { ...file, file_id: "FILE-2" }, "SP-ENC-01 Housing")).toBeUndefined();
  expect(findItemForSolid(parts, undefined, "SP-ENC-01 Housing")).toBeUndefined();
});
