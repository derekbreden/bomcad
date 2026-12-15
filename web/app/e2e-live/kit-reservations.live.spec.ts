import { expect, test } from "@playwright/test";
import { attachLiveAuditor, startLiveBomcadServer } from "./helpers/liveServer";

test("a later kit cannot take the rush order's twelve spools", async ({page}, info) => {
  const server = await startLiveBomcadServer();
  try {
    await server.apiFetch("/tenants/seed-sample", {method: "POST", body: {sample: "enterprise_mfg", slug: "valves"}});
    const path = "/tenants/valves/ops/work-orders";
    const post = (url: string, body: Record<string,unknown>) => server.apiFetch(path + url, {
      method: "POST", body: {company: "MH01", ...body},
    });
    const job = {id: "WO-000001", plant_id: "P100", item_id: "MHC-VALVE-ASSY", revision: "A",
      qty_ordered: "14", routing_id: "RT-MHC-VALVE-A", auto_release: true};
    await expect(post("", job)).rejects.toThrow(/MISSING_PARTS|short of available stock/);
    await post("", {...job, allow_missing_parts_override: true, override_reason: "Awaiting overnight stock."});
    const spool = async (id: string) => {
      type Row = { id: string; components: {part_id: string; available: string; qty_issued: string}[] };
      const list = await server.apiFetch<{work_orders: Row[]}>(path + "?company=MH01");
      return list.work_orders.find(wo => wo.id === id)!.components.find(line => line.part_id === "MHC-SPOOL-01");
    };
    const first = "WO-MH-3001";
    expect(await spool(first)).toMatchObject({available: "18", qty_issued: "0"});
    expect(await spool(job.id)).toMatchObject({available: "6", reserved_ahead: "12", first_order: first});
    await expect(post("/" + job.id + "/kit", {storage_location: "WH-MKE"})).rejects.toThrow(/6 free at P100/);
    const auditor = attachLiveAuditor(page);
    await server.authenticatePage(page, "#valves/operations/mes");
    const kit = page.getByTestId("wo-kit-btn-" + job.id);
    await kit.click();
    const drawer = page.getByTestId("wo-kit-modal");
    await expect(drawer).toContainText("12 reserved · WO-MH-3001 first");
    await expect(drawer).toContainText("6 free at P100 · Short 8");
    await expect(page.getByTestId("wo-kit-confirm-btn")).toBeDisabled();
    await page.screenshot({path: info.outputPath("priority.png")});
    await post("/" + first + "/cancel", {reason: "Replacement order authorized"});
    expect(await spool(job.id)).toMatchObject({available: "18", reserved_ahead: "0", first_order: null});
    await page.reload();
    await kit.click();
    await page.getByTestId("wo-kit-confirm-btn").click();
    await expect(drawer).toBeHidden();
    expect(await spool(job.id)).toMatchObject({available: "4", qty_issued: "14"});
    await auditor.assertClean(page);
  } finally {
    await server.stop();
  }
});
