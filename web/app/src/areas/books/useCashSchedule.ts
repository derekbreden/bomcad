import { useQuery } from "@tanstack/react-query";
import { bomcadApi } from "../../api/client";
import { todayIsoDate } from "../../lib/format";
import { useAppState } from "../../state/AppStateContext";
import { emptyPlan, type CashPlan, type CashSchedule } from "./cashPlan";

export function useCashSchedule(account: string, sample?: CashSchedule | null) {
  const { activeTenant, activeCompany, authUser, liveAuthenticated } = useAppState();
  const today = todayIsoDate();
  const key = JSON.stringify(["bomcad.cash", activeTenant, activeCompany ?? "", authUser?.email ?? "", account]);
  const query = useQuery({
    queryKey: ["cash-plan", key, today],
    queryFn: () => bomcadApi.booksOp<CashSchedule>(activeTenant, "books.cash.plan", {
      company: activeCompany, account, as_of: today,
    }),
    enabled: !sample && liveAuthenticated && !!account,
    refetchOnMount: "always", retry: false,
  });
  return { key, query, schedule: sample ?? (liveAuthenticated ? query.data : undefined) };
}

export function readPlan(key: string, sample: boolean) {
  try {
    const text = (sample ? sessionStorage : localStorage).getItem(key);
    if (!text) return emptyPlan();
    const value = JSON.parse(text) as CashPlan;
    if (!value.timing || !Array.isArray(value.items) || typeof value.reserve !== "string") return emptyPlan();
    return value;
  } catch { return emptyPlan(); }
}
