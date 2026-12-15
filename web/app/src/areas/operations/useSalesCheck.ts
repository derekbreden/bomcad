import { useEffect, useRef } from "react";
import { useMutation } from "@tanstack/react-query";

// The memoized request is the snapshot the buyer or salesperson checked. An edit
// retires it immediately, even if its reply is still on the way.
export function useSalesCheck<Request, Reply>(
  tenant: string,
  request: Request | null,
  evaluate: (tenant: string, body: Request) => Promise<Reply>,
  initialCheck?: string,
) {
  const { mutate, variables, data, isPending, error } = useMutation({
    mutationFn: (input: Request) => evaluate(tenant, input),
    retry: false,
  });
  const lastInitial = useRef<string | undefined>(undefined);
  useEffect(() => {
    if (!initialCheck) {
      lastInitial.current = undefined;
    } else if (request && initialCheck !== lastInitial.current) {
      lastInitial.current = initialCheck;
      mutate(request);
    }
  }, [initialCheck, mutate, request]);

  const current = request !== null && variables === request;
  return {
    result: current ? data : undefined,
    checking: current && isPending,
    error: current ? error : null,
    run: () => { if (request) mutate(request); },
  };
}
