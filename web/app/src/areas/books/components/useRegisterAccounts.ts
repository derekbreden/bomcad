import { useQuery } from "@tanstack/react-query";
import { bomcadApi } from "../../../api/client";
import { useAppState } from "../../../state/AppStateContext";
import type { BooksAccountDto } from "../../../types/domain";

export function useRegisterAccounts(asOf?: string, enabled = true) {
  const { activeTenant, activeCompany, liveAuthenticated } = useAppState();
  return useQuery({
    queryKey: ["books-accounts", activeTenant, activeCompany, asOf],
    queryFn: async () => {
      const result = await bomcadApi.booksOp<BooksAccountDto[] | { accounts: BooksAccountDto[] }>(
        activeTenant, "books.accounts.list", { company: activeCompany, ...(asOf ? { as_of: asOf } : {}) },
      );
      return Array.isArray(result) ? result : result.accounts ?? [];
    },
    enabled: enabled && liveAuthenticated,
    retry: false,
  });
}
