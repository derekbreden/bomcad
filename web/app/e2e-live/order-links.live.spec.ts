import { expect, test } from "@playwright/test";
import { startLiveBomcadServer } from "./helpers/liveServer";

test("a buyer's order link and metadata stay with the company that received it", async () => {
  const server = await startLiveBomcadServer();
  try {
    await server.apiFetch("/tenants/seed-sample", {
      method: "POST", body: { sample: "enterprise_mfg", slug: "midwest" },
    });
    const root = "/api/tenants/midwest/odata";
    const endpoint = root + "/API_SALES_ORDER_SRV/A_SalesOrder";
    const headers = { Cookie: server.cookieHeader, Accept: "application/json" };
    const id = "SO'42 #1 café";
    const created = await fetch(new URL(endpoint, server.url), {
      method: "POST",
      headers: { ...headers, "Content-Type": "application/json" },
      body: JSON.stringify({
        SalesOrder: id, SalesOrganization: "MH01", SoldToParty: "NORTHSTAR",
        TransactionCurrency: "USD", Plant: "MH-01",
        to_Item: [{
          Material: "BRG-9", SalesOrderItemText: "Bearing",
          RequestedQuantity: "2", RequestedQuantityUnit: "EA", UnitPrice: "8.25",
        }],
      }),
    });
    expect(created.status, await created.text()).toBe(201);
    const location = created.headers.get("location");
    expect(location).toBe(endpoint + "('SO''42%20%231%20caf%C3%A9')");
    const opened = await fetch(new URL(location!, server.url), { headers });
    expect(opened.status).toBe(200);
    const order = await opened.json();
    expect(order.SalesOrder).toBe(id);
    expect(order.TotalNetAmount).toBe("16.50");
    expect(order["@odata.context"]).toBe(root + "/$metadata#A_SalesOrder/$entity");
  } finally {
    await server.stop();
  }
});
