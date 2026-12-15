import { expect, test } from "@playwright/test";
import { attachLiveAuditor, startLiveBomcadServer } from "./helpers/liveServer";
import type { SalesOrderRecord } from "../src/types/domain";

test("rescheduling a two-line order follows the buyer's date and keeps a separate delivery", async ({page}, info) => {
  const server = await startLiveBomcadServer();
  try {
    await server.apiFetch("/tenants/seed-sample", {
      method: "POST", body: {sample: "enterprise_mfg", slug: "midwest"},
    });
    const path = "/tenants/midwest/master/sales-orders";
    const orders = async () => (await server.apiFetch<{items: {data: SalesOrderRecord}[]}>(path + "?company=MH01")).items;
    const source = (await orders())[0].data;
    const id = "SO-VALVES";
    const day = (offset: number) => {
      const date = new Date(source.order_date);
      date.setUTCDate(date.getUTCDate() + offset);
      return date.toISOString().slice(0, 10);
    };
    const lines = [source.lines[0], source.lines[1] ?? source.lines[0]].map((line, idx) => ({
      ...line, line_no: idx + 1, requested_date: day(14), qty_shipped: "0",
    }));
    await server.apiFetch(path, {method: "POST", body: {
      ...source, id, customer_po: "PO-811", requested_date: day(14), lines,
    }});
    const audit = attachLiveAuditor(page);
    await server.authenticatePage(page, "#midwest/operations/orders");
    let finishCheck!: () => void;
    const checking = new Promise<void>(resolve => { finishCheck = resolve; });
    await page.route(`**/sales/orders/${id}/diagnostics*`, async route => {
      await checking;
      await route.continue();
    }, {times: 1});
    const order = page.getByTestId("so-row-" + id);
    await order.getByText(id, {exact:true}).click();
    const edit = page.getByTestId("so-action-edit");
    try {
      await expect(page.getByText("Checking stock, holds and shipping details…")).toBeVisible();
      await expect(edit).toHaveCount(0);
    } finally {
      finishCheck();
    }
    await edit.click();
    const date = page.getByTestId("so-modal-req-date-input");
    const first = page.getByTestId("so-line-req-date-0");
    const second = page.getByTestId("so-line-req-date-1");
    await date.fill(day(38));
    await expect(first).toHaveValue(day(38));
    await expect(second).toHaveValue(day(38));
    await page.getByTestId("so-modal-save-btn").click();
    await expect(date).toBeHidden();
    const saved = (await orders()).find(o => o.data.id === id)!.data;
    expect([saved.requested_date, ...saved.lines.map(l => l.requested_date)]).toEqual(Array(3).fill(day(38)));
    await page.reload();
    if (!await edit.isVisible()) await order.getByText(id, {exact:true}).click();
    const download = page.waitForEvent("download");
    await page.getByTestId("so-action-ack-pdf").click();
    await (await download).saveAs(info.outputPath("acknowledgement.pdf"));
    await edit.click();
    await expect(first).toHaveValue(day(38));
    await expect(second).toHaveValue(day(38));
    await page.screenshot({path: info.outputPath("dates.png")});
    await second.fill(day(45));
    await date.fill(day(40));
    await expect(first).toHaveValue(day(40));
    await expect(second).toHaveValue(day(45));
    await page.getByTestId("so-modal-save-btn").click();
    await expect(date).toBeHidden();
    const split = (await orders()).find(o => o.data.id === id)!.data;
    expect(split.lines.map(l => l.requested_date)).toEqual([day(40), day(45)]);
    await audit.assertClean(page);
  } finally {
    await server.stop();
  }
});
