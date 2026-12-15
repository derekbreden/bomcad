import { useQuery, useQueryClient } from "@tanstack/react-query";
import { bomcadApi } from "../../api/client";
import { issuesApi } from "../../api/issuesClient";
import { inBrowserSample } from "../../lib/browserSample";
import { formatShortDate } from "../../lib/format";
import { emitNavHints } from "../../lib/navHints";
import { useAppState, useCapabilities } from "../../state/AppStateContext";

export const sampleWork = inBrowserSample ? import("./sampleWork").then(({ browserWork }) => browserWork()) : undefined;

type Board = Awaited<NonNullable<typeof sampleWork>>["issues"];
export const workBoard: Board = sampleWork ? {
  listProjects: async (...args) => (await sampleWork).issues.listProjects(...args),
  createProject: async (...args) => (await sampleWork).issues.createProject(...args),
  getBoard: async (...args) => (await sampleWork).issues.getBoard(...args),
  createIssue: async (...args) => (await sampleWork).issues.createIssue(...args),
  getIssue: async (...args) => (await sampleWork).issues.getIssue(...args),
  transitionIssue: async (...args) => (await sampleWork).issues.transitionIssue(...args),
  addComment: async (...args) => (await sampleWork).issues.addComment(...args),
  updateProject: async (...args) => (await sampleWork).issues.updateProject(...args),
  listIssues: async (...args) => (await sampleWork).issues.listIssues(...args),
  updateIssue: async (...args) => (await sampleWork).issues.updateIssue(...args),
  listSprints: async (...args) => (await sampleWork).issues.listSprints(...args),
  createSprint: async (...args) => (await sampleWork).issues.createSprint(...args),
  startSprint: async (...args) => (await sampleWork).issues.startSprint(...args),
  completeSprint: async (...args) => (await sampleWork).issues.completeSprint(...args),
  getMetrics: async (...args) => (await sampleWork).issues.getMetrics(...args),
  addLink: async (...args) => (await sampleWork).issues.addLink(...args),
  removeLink: async (...args) => (await sampleWork).issues.removeLink(...args),
} : issuesApi;

export async function projectMembers(tenant: string) {
  if (!sampleWork) return bomcadApi.listTenantMembers(tenant);
  return { tenant, members: (await sampleWork).members, available_roles: [] };
}

export interface Visit {
  visit_id: string;
  route_id: string;
  customer_id: string;
  property_id: string;
  visit_date: string;
  status: "scheduled" | "completed" | "skipped" | "skipped_rain" | "skipped_locked_gate" | "rescheduled";
  crew_id?: string;
  notes?: string;
  duration_minutes: number;
  billed_invoice_id?: string;
  billed_invoice_date?: string;
  appointment?: { project_key?: string; start_time?: string };
}

export interface Job {
  visit: Visit;
  name: string;
  customer: string;
  location: string;
  currency: string;
  terms_days: number;
  lines: { description: string; quantity: string; unit_price: string; amount: string }[];
  subtotal: string;
  tax_amount: string;
  total: string;
  issues: { key: string; title: string; open: boolean; note?: string; description: string }[];
}

export function visitTime(visit: Visit) {
  const time = visit.appointment?.start_time;
  if (!time) return "";
  const [hour, minute] = time.split(":").map(Number);
  return `${hour % 12 || 12}:${String(minute).padStart(2, "0")} ${hour < 12 ? "AM" : "PM"}`;
}

export function visitWhen(visit: Visit) {
  const date = formatShortDate(visit.visit_date, !visit.visit_date.startsWith(String(new Date().getFullYear())));
  return [date, visitTime(visit)].filter(Boolean).join(" · ");
}

export function jobStatus({ visit, issues }: Job) {
  if (visit.billed_invoice_id) return "Invoiced";
  if (visit.status === "completed") return "Complete";
  if (visit.status === "scheduled") return issues.some((issue) => issue.open) ? "On hold" : "Ready";
  return visit.status === "rescheduled" ? "Rescheduled" : "Skipped";
}

export function useJobs(enabled = true) {
  const { activeTenant, liveAuthenticated } = useAppState();
  return useQuery({
    queryKey: ["service-jobs", activeTenant],
    queryFn: async () => sampleWork ? (await sampleWork).jobs() : bomcadApi.booksOp<Job[]>(activeTenant, "books.service.jobs.list", {}),
    enabled: (inBrowserSample || liveAuthenticated) && enabled,
    retry: false,
  });
}

export function useWork() {
  const { activeTenant, activeCompany, liveAuthenticated, navigate } = useAppState();
  const caps = useCapabilities();
  const queryClient = useQueryClient();
  const jobs = useJobs();
  const projects = useQuery({
    queryKey: ["issues", activeTenant, "projects"],
    queryFn: () => workBoard.listProjects(activeTenant),
    enabled: inBrowserSample || liveAuthenticated,
    retry: false,
  });
  const refresh = () => Promise.all(["service-jobs", "issues", "books-visits", "books-routes", "books-service-customers"]
    .map((name) => queryClient.invalidateQueries({ queryKey: [name, activeTenant] })));
  const openBoard = (key: string) => {
    emitNavHints({ "bomcad.issues.focusProjectKey": key });
    navigate("work.issues");
  };
  const openProject = (key: string) => {
    emitNavHints({ "bomcad.work.focusProjectKey": key });
    navigate("work.projects");
  };
  const reviewInvoice = (visit: Visit) => {
    emitNavHints(visit.billed_invoice_id
      ? { "bomcad.books.focusInvoiceId": visit.billed_invoice_id,
          "bomcad.books.invoiceDate": visit.billed_invoice_date ?? visit.visit_date }
      : { "bomcad.books.focusVisitId": visit.visit_id });
    navigate("books.money-in");
  };
  return {
    tenant: activeTenant, company: activeCompany, jobs, projects, refresh, openBoard, openProject, reviewInvoice,
    canEditIssues: inBrowserSample || !caps.is_agent && caps.can_write_draft,
    canSchedule: inBrowserSample || !caps.is_agent && (caps.can_write_sales || caps.can_post_invoice || caps.can_post_journal),
    canFinish: inBrowserSample || !caps.is_agent && caps.can_post_journal,
  };
}
