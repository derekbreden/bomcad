import { afterEach, describe, expect, it, vi } from "vitest";
import { fireEvent, screen } from "@testing-library/react";
import { jsonResp, renderLive } from "../../test/liveView";
import { PdmVaultPanel } from "./PdmVaultPanel";

afterEach(() => {
  vi.restoreAllMocks();
  localStorage.clear();
  sessionStorage.clear();
});

describe("Drawings & Vault for one part", () => {
  it("PdmVaultPanel opens on the selected part's own files, counted the way the Parts & 3D tab counts them", async () => {
    vi.spyOn(globalThis, "fetch").mockImplementation(async () => jsonResp({ ok: true, data: {} }));
    const ownFile = {
      file_id: "FILE-OWN-1", filename: "valve-assy.step", mime_type: "model/step", size_bytes: 2048,
      sha256: "1".repeat(32), url: "/api/tenants/ridgeway-cnc/files/FILE-OWN-1", linked_entity_kind: "item",
      linked_entity_id: "PRT-A", pdm_state: "released", revision: "A",
    };
    const otherFile = {
      file_id: "FILE-OTHER-1", filename: "bracket.step", mime_type: "model/step", size_bytes: 2048,
      sha256: "2".repeat(32), url: "/api/tenants/ridgeway-cnc/files/FILE-OTHER-1", linked_entity_kind: "item",
      linked_entity_id: "PRT-B", pdm_state: "in_work", revision: "A",
    };
    renderLive(
      "ridgeway-cnc",
      "cnc_job_shop",
      <PdmVaultPanel files={[ownFile, otherFile]} selectedPartId="PRT-A" partFiles={[ownFile]} active3dFileId={null} downloadingFileId={null} onLoad3dFile={vi.fn()} onDownloadFile={vi.fn()} />,
    );

    await screen.findByTestId("pdm-file-row-FILE-OWN-1");
    expect(screen.getByTestId("pdm-filter-all").textContent).toBe("All (1)");
    expect(screen.queryByTestId("pdm-file-row-FILE-OTHER-1")).toBeNull();

    fireEvent.click(screen.getByLabelText("Only PRT-A"));
    expect(await screen.findByTestId("pdm-file-row-FILE-OTHER-1")).toBeInTheDocument();
    expect(screen.getByTestId("pdm-filter-all").textContent).toBe("All (2)");
  });
});
