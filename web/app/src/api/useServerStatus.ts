import { useQuery } from "@tanstack/react-query";
import { bomcadApi } from "./client";

export function useServerStatus(enabled = true, watch = false) {
  return useQuery({
    queryKey: ["server-status"],
    queryFn: () => bomcadApi.health(),
    enabled,
    staleTime: 60_000,
    refetchOnWindowFocus: watch,
    refetchInterval: (query) => watch && query.state.data?.hosted ? 180_000 : false,
    retry: false,
  });
}
