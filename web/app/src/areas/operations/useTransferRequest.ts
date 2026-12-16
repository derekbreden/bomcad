import { inBrowserSample } from "../../lib/browserSample";
import { useMutation, useQueryClient } from "@tanstack/react-query";
import { bomcadApi } from "../../api/client";
import { formatShortDate, parseDecimal } from "../../lib/format";
import { useAppState, useCapabilities } from "../../state/AppStateContext";

interface TransferRequest {
  partId: string;
  fromPlantId: string;
  toPlantId: string;
  qty: string;
  requiredDate?: string;
  destination?: string;
  notes?: string;
}

export function useTransferRequest() {
  const { activeTenant, activeTenantObj, pushToast, reportApiError } = useAppState();
  const company = activeTenantObj?.companies?.[0] ?? "US01";
  const caps = useCapabilities();
  const client = useQueryClient();
  const canRequest = !inBrowserSample && (caps.can_edit_planning_params || caps.can_post_stock || caps.can_manage_procurement);
  const request = useMutation({
    mutationFn: (item: TransferRequest) =>
      bomcadApi.expediteTransfer(activeTenant, {
        company,
        from_plant_id: item.fromPlantId,
        to_plant_id: item.toPlantId,
        part_id: item.partId,
        qty: item.qty,
        required_date: item.requiredDate || undefined,
        priority: "expedite",
        dispatch_now: false,
        dest_storage_location: item.destination,
        notes: item.notes?.trim() || undefined,
      }),
    onSuccess: async (res, item) => {
      await Promise.all(
        ["ops-multi-plant-stock", "mrp-md04", "mrp-md07", "overview"].map((key) =>
          client.invalidateQueries({ queryKey: [key, activeTenant] }),
        ),
      );
      const arrival = (res.sto as { due_date?: string } | undefined)?.due_date ?? item.requiredDate;
      pushToast({
        tone: "ok",
        title: `Transfer requested · ${res.transfer_id ?? res.sto_id}`,
        detail: `Waiting for the warehouse to ship ${item.qty} of ${item.partId} from ${item.fromPlantId} to ${item.toPlantId}.${arrival ? ` Expected ${formatShortDate(arrival)}.` : ""}`,
      });
    },
    onError: (err, item) => reportApiError(`Request transfer of ${item.partId}`, err),
  });
  return {
    canRequest,
    requesting: request.isPending,
    requestTransfer: (item: TransferRequest, onSuccess?: () => void) => {
      if (!canRequest || request.isPending) return;
      if (!(parseDecimal(item.qty) > 0)) {
        pushToast({ tone: "warn", title: "Enter a transfer quantity greater than zero." });
        return;
      }
      request.mutate(item, { onSuccess });
    },
  };
}
