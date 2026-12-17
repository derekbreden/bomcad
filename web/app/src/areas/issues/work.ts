import { useQuery, useQueryClient } from "@tanstack/react-query";
import { bomcadApi } from "../../api/client";
import { issuesApi } from "../../api/issuesClient";
import { inBrowserSample } from "../../lib/browserSample";
import { formatShortDate, todayIsoDate } from "../../lib/format";
import { getProfileConfig } from "../../lib/profiles";
import { sampleCompanies } from "../../lib/studios";
import { emitNavHints } from "../../lib/navHints";
import { useAppState, useCapabilities } from "../../state/AppStateContext";
import { useOpenInvoice } from "../operations/InvoiceBalance";
import type { LiveServiceCustomer } from "../books/components/ServiceCrmPanel";
import { visitTime } from "./visitDates";
import type { Agreement } from "./agreements";

export const sampleWork = inBrowserSample ? import("./sampleWork").then(({ browserWork }) => browserWork()) : undefined;

const trialCompanies = new Map<string, NonNullable<typeof sampleWork>>();
export function trialWork(tenant: string) {
  const profile = (["hardware_d2c", "enterprise_mfg", "smb_general"] as const)
    .find(key => sampleCompanies[key].slug === tenant);
  if (!profile) return sampleWork!;
  let board = trialCompanies.get(tenant);
  if (!board) {
    board = import("./sampleWork").then(({ browserWork }) => browserWork(profile));
    trialCompanies.set(tenant, board);
  }
  return board;
}

type Board = Awaited<NonNullable<typeof sampleWork>>["issues"];
export const workBoard: Board = sampleWork ? {
  listProjects: async (...args) => (await trialWork(args[0])).issues.listProjects(...args),
  createProject: async (...args) => (await trialWork(args[0])).issues.createProject(...args),
  getBoard: async (...args) => (await trialWork(args[0])).issues.getBoard(...args),
  createIssue: async (...args) => (await trialWork(args[0])).issues.createIssue(...args),
  getIssue: async (...args) => (await trialWork(args[0])).issues.getIssue(...args),
  recordContact: async (...args) => (await trialWork(args[0])).issues.recordContact(...args),
  transitionIssue: async (...args) => (await trialWork(args[0])).issues.transitionIssue(...args),
  addComment: async (...args) => (await trialWork(args[0])).issues.addComment(...args),
  updateProject: async (...args) => (await trialWork(args[0])).issues.updateProject(...args),
  listIssues: async (...args) => (await trialWork(args[0])).issues.listIssues(...args),
  updateIssue: async (...args) => (await trialWork(args[0])).issues.updateIssue(...args),
  listSprints: async (...args) => (await trialWork(args[0])).issues.listSprints(...args),
  createSprint: async (...args) => (await trialWork(args[0])).issues.createSprint(...args),
  startSprint: async (...args) => (await trialWork(args[0])).issues.startSprint(...args),
  releaseReview: async (...args) => (await trialWork(args[0])).issues.releaseReview(...args),
  purchaseBudgets: async (...args) => (await trialWork(args[0])).issues.purchaseBudgets(...args),
  adjustPurchaseBudget: async (...args) => (await trialWork(args[0])).issues.adjustPurchaseBudget(...args),
  releaseFollowUps: async (...args) => (await trialWork(args[0])).issues.releaseFollowUps(...args),
  recordDeployment: async (...args) => (await trialWork(args[0])).issues.recordDeployment(...args),
  recordReleaseReply: async (...args) => (await trialWork(args[0])).issues.recordReleaseReply(...args),
  decideRelease: async (...args) => (await trialWork(args[0])).issues.decideRelease(...args),
  completeSprint: async (...args) => (await trialWork(args[0])).issues.completeSprint(...args),
  getMetrics: async (...args) => (await trialWork(args[0])).issues.getMetrics(...args),
  addLink: async (...args) => (await trialWork(args[0])).issues.addLink(...args),
  removeLink: async (...args) => (await trialWork(args[0])).issues.removeLink(...args),
} : issuesApi;

export async function projectMembers(tenant: string) {
  if (!sampleWork) return bomcadApi.listTenantMembers(tenant);
  return { tenant, members: (await trialWork(tenant)).members, available_roles: [] };
}

export interface VisitAssignment {
  start_time?: string;
  crew_id?: string;
  crew_instructions?: string;
}

export interface SalesVisitLine {
  order_id: string;
  line_no: number;
  unit: string;
}

export interface Visit {
  visit_id: string;
  route_id: string;
  customer_id: string;
  property_id: string;
  visit_date: string;
  status: "scheduled" | "cancelled" | "completed" | "skipped" | "skipped_rain" | "skipped_locked_gate" | "rescheduled";
  crew_id?: string;
  notes?: string;
  duration_minutes: number;
  mileage?: string;
  chemical_applications?: unknown[];
  add_on_lines?: { description: string; quantity: string; unit_price: string; taxable?: boolean }[];
  photos?: { photo_id: string; attachment_id: string; kind: string }[];
  billed_invoice_id?: string;
  billed_invoice_date?: string;
  appointment?: { return_visit?: { original: string; ticket_key: string }; agreement?: Agreement; lines?: {taxable: boolean}[]; sales_line?: SalesVisitLine; project_key?: string; start_time?: string; crew_instructions?: string };
}

export interface Job {
  revision: number;
  visit: Visit;
  crew_key?: string;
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

export function visitWhen(visit: Visit) {
  const date = formatShortDate(visit.visit_date, !visit.visit_date.startsWith(String(new Date().getFullYear())));
  return [date, visitTime(visit)].filter(Boolean).join(" · ");
}

export function readyToInvoice({ visit, total }: Job) {
  return visit.status === "completed" && !visit.appointment?.sales_line && !visit.billed_invoice_id && Number(total) > 0;
}

export function jobStatus({ visit, issues }: Job) {
  if (visit.billed_invoice_id) return "Invoiced";
  if (visit.status === "completed") return "Complete";
  if (visit.status === "cancelled") return "Cancelled";
  if (visit.status === "scheduled") {
    if (issues.some((issue) => issue.open)) return "On hold";
    return visit.visit_date > todayIsoDate() ? "Scheduled" : "Ready";
  }
  return visit.status === "rescheduled" ? "Rescheduled" : "Skipped";
}

export function jobSearchText({ visit, name, customer, location, issues }: Job) {
  return [
    visit.visit_id, name, customer, location, visit.crew_id, visit.visit_date, visitWhen(visit),
    visit.appointment?.sales_line?.order_id, visit.appointment?.return_visit?.ticket_key, visit.appointment?.crew_instructions, visit.notes, visit.billed_invoice_id,
    ...issues.flatMap((ticket) => [ticket.key, ticket.title, ticket.description, ticket.note]),
  ].join(" ").toLowerCase();
}

export function useJobs(enabled = true) {
  const { activeTenant, liveAuthenticated, authUser } = useAppState();
  return useQuery({
    queryKey: ["service-jobs", activeTenant, authUser?.email],
    gcTime: inBrowserSample ? Infinity : undefined,
    refetchOnMount: inBrowserSample ? true : "always",
    queryFn: async () => sampleWork ? (await trialWork(activeTenant)).jobs() : bomcadApi.booksOp<Job[]>(activeTenant, "books.service.jobs.list", {}),
    enabled: (inBrowserSample || liveAuthenticated) && enabled,
    retry: false,
  });
}

export function useServiceCustomers(tenant: string, enabled = true) {
  return useQuery({
    queryKey: ["books-service-customers", tenant],
    queryFn: async () => sampleWork ? (await trialWork(tenant)).customers() : bomcadApi.booksOp<LiveServiceCustomer[]>(tenant, "books.service.customers.list", {}),
    enabled, retry: false, refetchOnMount: "always",
  });
}

export function serviceLocation(site: LiveServiceCustomer["properties"][number], customer?: string) {
  const region = [site.state, site.postal_code].filter(Boolean).join(" ");
  const address = [site.street, site.city, region].filter(Boolean).join(", ");
  const label = [site.street, address, customer].includes(site.label) ? "" : site.label;
  return [label, address].filter(Boolean).join(" · ");
}

export function useWork() {
  const { activeTenant, activeCompany, activeTenantProfile, liveAuthenticated, navigate } = useAppState();
  const caps = useCapabilities();
  const queryClient = useQueryClient();
  const jobs = useJobs();
  const storedCrews = new Set<string>();
  const crewKeys = new Map<string, string>();
  for (const { visit, crew_key } of jobs.data ?? []) {
    if (!visit.crew_id) continue;
    storedCrews.add(visit.crew_id);
    if (crew_key) crewKeys.set(visit.crew_id, crew_key);
  }
  const crews = [...storedCrews].sort();
  const projects = useQuery({
    queryKey: ["issues", activeTenant, "projects"],
    queryFn: () => workBoard.listProjects(activeTenant),
    enabled: inBrowserSample || liveAuthenticated,
    retry: false,
  });
  const refresh = async () => {
    await Promise.all([
      ...["service-jobs", "issues", "issues-detail", "books-visits", "books-routes", "books-service-customers", "master-customers-cpq"]
        .map(name => queryClient.invalidateQueries({ queryKey: [name, activeTenant] })),
      queryClient.invalidateQueries({ queryKey: ["master", activeTenant, "customers"] }),
      ...(liveAuthenticated ? ["master-sales-orders", "sales-order-diagnostics", "sales-orders-readiness"].map(name =>
        queryClient.invalidateQueries({ queryKey: [name, activeTenant] })) : []),
    ]);
    if (sampleWork && (await trialWork(activeTenant)).jobs().some(j => j.visit.appointment?.sales_line)) {
      const { refreshSampleSupply } = await import("../operations/SalesSampleOrders");
      refreshSampleSupply(queryClient, activeTenant, activeCompany);
    }
  };
  const openBoard = (key: string) => {
    emitNavHints({ "bomcad.issues.focusProjectKey": key });
    navigate("work.issues");
  };
  const openProject = (key: string) => {
    emitNavHints({ "bomcad.work.focusProjectKey": key });
    navigate("work.projects");
  };
  const crewNotes = liveAuthenticated && !caps.is_agent && caps.can_post_journal &&
    getProfileConfig(activeTenantProfile).books.moneyInTabs.includes("visits") ? (visit: Visit) => {
    emitNavHints({ "bomcad.books.fieldVisitId": visit.visit_id });
    navigate("books.money-in");
  } : undefined;
  const openInvoice = useOpenInvoice();
  const reviewInvoice = (visit: Visit) => {
    if (visit.billed_invoice_id) {
      openInvoice({ reference: visit.billed_invoice_id, date: visit.billed_invoice_date ?? visit.visit_date });
    } else {
      emitNavHints({ "bomcad.books.focusVisitId": visit.visit_id });
      navigate("books.money-in");
    }
  };
  return {
    tenant: activeTenant, company: activeCompany, jobs, crews, crewKeys, projects, refresh, openBoard, openProject, reviewInvoice, crewNotes,
    canEditIssues: inBrowserSample || !caps.is_agent && caps.can_write_draft,
    canSchedule: inBrowserSample || !caps.is_agent && (caps.can_write_sales || caps.can_post_invoice || caps.can_post_journal),
    canFinish: inBrowserSample || !caps.is_agent && caps.can_post_journal,
  };
}
