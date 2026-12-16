import { formatShortDate } from "../../lib/format";
import type { InspectedRecord, WorkOrderRecord } from "../../types/domain";

export function sampleProductionOrder(
  tenant: string, work: WorkOrderRecord, openSale?: () => void,
): InspectedRecord {
  return {
    id: work.id, kind: "Work order", area: "operations", title: work.id,
    subtitle: `${work.item_id} · Rev ${work.revision} · ${work.plant_id}`,
    deepLink: `bomcad://${tenant}/operations/mes/${encodeURIComponent(work.id)}`,
    sections: [
      {
        title: "Production",
        items: [
          { label: "Start", value: formatShortDate(work.start_date, true) },
          { label: "Due", value: formatShortDate(work.due_date, true) },
          { label: "Complete", value: `${work.qty_completed ?? 0} of ${work.qty_ordered}` },
        ],
        actions: openSale ? [{ label: `Open ${work.sales_order_id} →`, onClick: openSale }] : undefined,
      },
      {
        title: "Materials issued",
        items: (work.components ?? []).map(part => ({
          label: part.part_id, value: `${part.qty_issued ?? 0} of ${part.qty_required} ${part.unit}`,
        })),
      },
    ],
  };
}
