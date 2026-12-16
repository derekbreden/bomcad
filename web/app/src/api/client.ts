import { inBrowserSample } from "../lib/browserSample";
/**
 * Bomcad Typed HTTP Client (`/api/*`)
 *
 * - Consumes generated OpenAPI types from `src/api/generated/schema.d.ts`.
 * - Unwraps `{ ok: true, data }` and raises structured `BomcadApiError` for `{ ok: false, error }`.
 * - Supports HttpOnly session cookies (`credentials: "include"`), Bearer tokens, Tauri
 *   `get_local_server_info` + `bomcad://deep-link` event listeners, and automatic local
 *   loopback-exchange (`/api/auth/loopback-exchange`).
 * - Handles binary PDF / ZIP / ACH downloads and binary ArrayBuffer->base64 uploads cleanly.
 */

import type { components } from "./generated/schema";
import type { PickupRequest, Receipt } from "../types/counter";
import type {
  AuthTenantMembership,
  CapabilityMap,
  AddSalesOrderNoteRequest,
  AddTenantMemberRequest,
  AddTenantMemberResponse,
  AgCccLoanRecord,
  AgCccLoanRequest,
  AgCccLoanSettlementRecord,
  AgCoopEquityRedemptionRecord,
  AgCropShareLandlordStatement,
  AgCropShareLeaseRecord,
  AgCropShareLeaseRequest,
  AgCropShareSplitRecord,
  AgCropShareSplitRequest,
  AgGrainBinDepositRecord,
  AgGrainBinDepositRequest,
  AgGrainBinSummary,
  AgGrainContractRecord,
  AgGrainContractRequest,
  AgGrainScaleTicketRecord,
  AgGrainScaleTicketRequest,
  AgPatronageDividendRecord,
  AgPatronageDividendRequest,
  AgRedeemCoopEquityRequest,
  AgSettleCccLoanRequest,
  ApproveEcoRequest,
  AwardSalesQuoteRequest,
  BackupRestoreResponse,
  BankReconciliationPdfRequest,
  BatchApproveAndExecuteRequest,
  BatchConvertPlannedOrdersRequest,
  BooksAccountDto,
  BooksUpdateAccountRequest,
  BusinessProfile,
  CadClashScanRequest,
  CadClashScanResponse,
  CadFitRequest,
  CadFitRuleDto,
  CadFitRunsListResponse,
  CadPrintRequest,
  CancelOrderRequest,
  ClockAction,
  CompanyBrandingDto,
  CompleteCapaActionRequest,
  CompleteWorkOrderRequest,
  ConfiguratorDomainsRequest,
  ConfiguratorDomainsResponse,
  ConfiguratorFamiliesResponse,
  ConfigureVariantRequest,
  ConfigureVariantResponse,
  ConvertRequisitionToPoRequest,
  ConvertSingleRequisitionToPoRequest,
  CreateEcoRequest,
  CreateEtoProjectRequest,
  CreateQualityCapaRequest,
  CreateQualityGaugeRequest,
  CreateQualityInspectionRequest,
  CreateQualityNcrRequest,
  CreateQualityPlanRequest,
  CreateSalesQuoteRequest,
  CreateWorkOrderRequest,
  CustomConfiguratorFamiliesResponse,
  CustomConfiguratorFamilyDto,
  Customer360Response,
  CutRemnantRequest,
  DispatchMrpCm25Request,
  DispositionNcrRequest,
  DispositionNcrResponse,
  DrawingBalloonDto,
  DrawingBalloonsListResponse,
  EcoCommentDto,
  EcoDetailResponse,
  EcoRecordDto,
  EcoWorkflowDto,
  EnterpriseAcresRecord,
  EtoPhaseTransitionResponse,
  EtoProjectDto,
  EtoProjectsListResponse,
  ExecuteMrpExceptionRequest,
  ExpeditePurchaseOrderRequest,
  ExpeditePurchaseOrderResponse,
  ExportEcoToJiraRequest,
  ExportEcoToJiraResponse,
  FileCheckinRequest,
  FileHistoryResponse,
  FilePdmMutationResponse,
  Finance1099IrisRequest,
  Finance1099IrisResponse,
  FinanceJournalQuery,
  FinanceJournalResponse,
  HanaChangeAuditResponse,
  HanaCompareSourceRequest,
  HanaCustomTableRowsResponse,
  HanaImportRequest,
  HanaSourceKind,
  HanaTreasuryResponse,
  HanaWmPmQmResponse,
  ImplementEcoRequest,
  ImplementEcoResponse,
  IntegrationCredentialSummary,
  InvoiceMatchAnalyzerRequest,
  IssuePurchaseOrderRequest,
  IssuePurchaseOrderResponse,
  ItemWhereUsedResponse,
  KitWorkOrderRequest,
  LandedCostRequest,
  LedgerMovementsQuery,
  LedgerMovementsResponse,
  LedgerReconcileResponse,
  ListTenantMembersResponse,
  LockTaxYearReport,
  MasterEntitySlug,
  MesExecutionDto,
  MrpCm25Response,
  MrpExceptionTriageRecord,
  MrpPeggingResponse,
  NexusSummaryResponse,
  OutsideProcessReceiveRequest,
  OutsideProcessSendRequest,
  PaperReconcileCompleteRequest,
  PaperReconcileHistoryItem,
  PaperReconcileStatusReport,
  PaperReconcileStatusRequest,
  PaperReconcileToggleRequest,
  PaperReconcileToggleResult,
  PatchEcoRequest,
  PatchPurchaseOrderLineRequest,
  PatchPurchaseOrderLineResponse,
  PatchSalesOrderNoteRequest,
  PayrollFilingSummaryResponse,
  PcMarsMigrationReport,
  PcMarsMigrationRequest,
  PostEcoCommentRequest,
  PurchaseOrderPdfRequest,
  PushEcoToWorkOrdersRequest,
  PushEcoToWorkOrdersResponse,
  QualityCapaDto,
  QualityGaugeDto,
  QualityCertificateDto,
  QualityInspectionDto,
  QualityNcrDto,
  QualityPlanDto,
  ReceivePurchaseOrderRequest,
  ReceiveRemnantRequest,
  RejectEcoRequest,
  ReleaseMtoWorkOrderRequest,
  ReleaseMtoWorkOrderResponse,
  ReleaseWorkOrderRequest,
  ReleaseWorkOrderResponse,
  RemnantReturnRequest,
  RemoveTenantMemberResponse,
  RequestEcoChangesRequest,
  RequestSalesOrderPricingApprovalRequest,
  RequestSalesOrderPricingApprovalResponse,
  RescheduleOrderRequest,
  ResolveSalesOrderNoteRequest,
  ReviseTenantFileRequest,
  ReviseTenantFileResponse,
  RunCadFitRulesRequest,
  RunCadFitRulesResponse,
  RunMrpRequest,
  SalesAtpRequest,
  SalesAtpResponse,
  SalesEscalationsQuery,
  SalesEscalationsResponse,
  SalesOrderDiagnosticsResponse,
  SalesOrderNoteMutationResponse,
  SalesOrderRecord,
  SalesOrdersReadinessSummaryResponse,
  SalesPriceListsResponse,
  SalesPriceLookupRequest,
  SalesPriceLookupResponse,
  SapAuditAnalyzerRequest,
  SaveMrpExceptionTriageRequest,
  ScrapAndRemakeInput,
  SeedSampleTenantRequest,
  SeedSampleTenantResponse,
  ShipSalesOrderRequest,
  ShortageAnalyzerRequest,
  SignoffEcoRequest,
  SignoffEcoResponse,
  SpawnCapaEcoResponse,
  SpawnNcrEcoResponse,
  SpawnQualityEcoRequest,
  SplitPlannedOrderRequest,
  SplitWorkOrderRequest,
  SplitWorkOrderResponse,
  StageRescueStoRequest,
  StageRescueStoResponse,
  SubmitEcoRequest,
  SubmitEcoResponse,
  TenantBackupDownload,
  TenantFileMeta,
  TenantFilesListResponse,
  TenantMemberDto,
  TenantSummary,
  TransitionFilePdmRequest,
  TransitionFilePdmResponse,
  TriggerIntegrationSyncRequest,
  UpdateCompanyBrandingRequest,
  UpdateEcoChecklistItemRequest,
  UpdateEcoChecklistItemResponse,
  UpdateEtoProjectPhaseRequest,
  UpdateSalesOrderBlocksRequest,
  UpdateSalesOrderBlocksResponse,
  UpdateTenantMemberRequest,
  UpdateWorkOrderComponentsRequest,
  UpdateWorkOrderComponentsResponse,
  UploadTenantFileRequest,
  UpsertCadFitRuleRequest,
  UpsertCustomConfiguratorFamilyResponse,
  UpsertDrawingBalloonRequest,
  UpsertEcoWorkflowRequest,
  UpsertIntegrationCredentialRequest,
  UpsertSalesPriceListRequest,
  UpsertSalesPriceListResponse,
  VerifyCloseCapaRequest,
  VerifyCloseCapaResponse,
  WorkOrderAvailabilityReport,
} from "../types/domain";
import type { OfflineQueuedMutation } from "../offline/queue";

export type { HanaImportRequest, HanaSourceKind };

export type OpenApiSchemas = components["schemas"];
export type ApiErrorShape = OpenApiSchemas["ApiErrorEnvelope"]["error"];

export class BomcadApiError extends Error {
  readonly status: number;
  readonly code: string;
  readonly details: unknown;

  constructor(status: number, code: string, message: string, details: unknown = null) {
    super(message);
    this.name = "BomcadApiError";
    this.status = status;
    this.code = code;
    this.details = details;
  }
}

export function formatApiError(err: unknown): {
  status?: number;
  code: string;
  message: string;
  title: string;
} {
  if (err instanceof BomcadApiError) {
    const title = `${err.status} ${err.code}`;
    return {
      status: err.status,
      code: err.code,
      message: err.message,
      title,
    };
  }
  const message =
    err instanceof TypeError
      ? "Bomcad couldn't reach its server."
      : err instanceof Error
        ? err.message
        : String(err);
  return {
    code: "REQUEST_FAILED",
    message,
    title: "REQUEST_FAILED",
  };
}

const TOKEN_STORAGE_KEY = "bomcad.auth.token";

export interface TauriLocalServerInfo {
  origin?: string;
  apiBase?: string;
  api_base?: string;
  port?: number;
  workspaceDir?: string;
  activeProjectDir?: string | null;
  loopbackExchangeToken?: string;
  loopback_exchange_token?: string;
  loopback_token?: string;
  exchangeEndpoint?: string;
  ready?: boolean;
}

interface TauriEventPayload<T = unknown> {
  event: string;
  id?: number;
  payload: T;
}

interface TauriInternalsLike {
  invoke?: <T = unknown>(cmd: string, args?: Record<string, unknown>) => Promise<T>;
  transformCallback?: (cb: (event: TauriEventPayload) => void, once?: boolean) => number;
}

interface TauriGlobalLike {
  core?: {
    invoke?: <T = unknown>(cmd: string, args?: Record<string, unknown>) => Promise<T>;
  };
  event?: {
    listen?: <T = unknown>(
      event: string,
      handler: (event: TauriEventPayload<T>) => void,
    ) => Promise<() => void>;
  };
}

declare global {
  interface Window {
    __BOMCAD_LOOPBACK_TOKEN__?: string;
    __BOMCAD_API_BASE__?: string;
    __TAURI_INTERNALS__?: TauriInternalsLike;
    __TAURI__?: TauriGlobalLike;
  }
}

export function isTauriRuntime(): boolean {
  if (typeof window === "undefined") return false;
  return Boolean(window.__TAURI_INTERNALS__ || window.__TAURI__);
}

export async function tauriInvoke<T = unknown>(
  cmd: string,
  args?: Record<string, unknown>,
): Promise<T | null> {
  if (typeof window === "undefined") return null;
  const invokeFn = window.__TAURI__?.core?.invoke ?? window.__TAURI_INTERNALS__?.invoke;
  if (typeof invokeFn !== "function") return null;
  return await invokeFn<T>(cmd, args);
}

/**
 * Subscribes to a Tauri v2 event (such as `"bomcad://deep-link"`) across both
 * `window.__TAURI__.event.listen` (withGlobalTauri) and raw `window.__TAURI_INTERNALS__`.
 */
export async function listenTauriEvent<T = string>(
  eventName: string,
  handler: (payload: T) => void,
): Promise<(() => void) | null> {
  if (typeof window === "undefined") return null;

  const directListen = window.__TAURI__?.event?.listen;
  if (typeof directListen === "function") {
    return await directListen<T>(eventName, (ev) => {
      handler(ev.payload);
    });
  }

  const internals = window.__TAURI_INTERNALS__;
  if (
    internals &&
    typeof internals.invoke === "function" &&
    typeof internals.transformCallback === "function"
  ) {
    const callbackId = internals.transformCallback((ev) => {
      handler(ev.payload as T);
    }, false);
    const eventId = await internals.invoke<number>("plugin:event|listen", {
      event: eventName,
      target: { kind: "Any" },
      handler: callbackId,
    });
    return () => {
      void internals
        .invoke?.("plugin:event|unlisten", { event: eventName, eventId })
        .catch(() => {});
    };
  }

  return null;
}

/**
 * Discovers local loopback server config and pending cold-start deep links when hosted in Tauri v2.
 */
export async function bootstrapTauriDesktop(): Promise<{
  isTauri: boolean;
  apiBase?: string;
  loopbackToken?: string;
  pendingDeepLink?: string | null;
}> {
  if (!isTauriRuntime()) {
    return { isTauri: false };
  }

  let apiBase: string | undefined;
  let loopbackToken: string | undefined;
  let pendingDeepLink: string | null = null;

  try {
    const info = await tauriInvoke<TauriLocalServerInfo>("get_local_server_info");
    if (info) {
      const candidateBase =
        info.apiBase?.trim() ||
        info.api_base?.trim() ||
        (info.origin ? `${info.origin.replace(/\/+$/, "")}/api` : undefined);
      if (candidateBase) {
        apiBase = candidateBase.replace(/\/+$/, "");
        window.__BOMCAD_API_BASE__ = apiBase;
      }

      const candidateToken =
        info.loopbackExchangeToken?.trim() ||
        info.loopback_exchange_token?.trim() ||
        info.loopback_token?.trim();
      if (candidateToken) {
        loopbackToken = candidateToken;
        window.__BOMCAD_LOOPBACK_TOKEN__ = loopbackToken;
      }
    }
  } catch {
    // Allow callers to proceed to health check / login flow if command is unavailable.
  }

  try {
    const pending = await tauriInvoke<string | null>("get_pending_deep_link");
    if (typeof pending === "string" && pending.trim().length > 0) {
      pendingDeepLink = pending.trim();
    }
  } catch {
    // Ignore when no pending deep-link command is exposed.
  }

  return { isTauri: true, apiBase, loopbackToken, pendingDeepLink };
}

export function getApiBaseUrl(): string {
  if (typeof window !== "undefined" && window.__BOMCAD_API_BASE__) {
    return window.__BOMCAD_API_BASE__.replace(/\/+$/, "");
  }
  const envBase = (import.meta as unknown as { env?: Record<string, string | undefined> }).env
    ?.VITE_BOMCAD_API_BASE;
  if (envBase) return envBase.replace(/\/+$/, "");
  return "/api";
}

export function getStoredBearerToken(): string | null {
  try {
    return localStorage.getItem(TOKEN_STORAGE_KEY);
  } catch {
    return null;
  }
}

export function setStoredBearerToken(token: string | null): void {
  try {
    if (token) localStorage.setItem(TOKEN_STORAGE_KEY, token);
    else localStorage.removeItem(TOKEN_STORAGE_KEY);
  } catch {
    // Ignore restricted storage contexts.
  }
}

function buildHeaders(extra?: Record<string, string>, includeJsonContentType = true): Headers {
  const headers = new Headers();
  if (includeJsonContentType) {
    headers.set("Content-Type", "application/json");
  }
  headers.set("Accept", "application/json");
  const token = getStoredBearerToken();
  if (token) {
    headers.set("Authorization", `Bearer ${token}`);
  }
  if (extra) {
    for (const [k, v] of Object.entries(extra)) {
      headers.set(k, v);
    }
  }
  return headers;
}

export async function apiRequest<T>(
  path: string,
  options: {
    method?: "GET" | "POST" | "PUT" | "PATCH" | "DELETE";
    body?: unknown;
    query?: Record<string, string | number | boolean | undefined | null>;
    headers?: Record<string, string>;
    signal?: AbortSignal;
    rawBody?: BodyInit;
  } = {},
): Promise<T> {
  if (inBrowserSample) throw new BomcadApiError(400, "SAMPLE", "Open your own company to use this tool.");
  const base = getApiBaseUrl();
  const normalizedPath = path.startsWith("/") ? path : `/${path}`;
  const originFallback =
    typeof window !== "undefined" &&
    window.location.origin &&
    window.location.origin !== "null"
      ? window.location.origin
      : "http://localhost";
  const url = new URL(`${base}${normalizedPath}`, originFallback);

  if (options.query) {
    for (const [key, val] of Object.entries(options.query)) {
      if (val !== undefined && val !== null && val !== "") {
        url.searchParams.set(key, String(val));
      }
    }
  }

  const method = options.method ?? "GET";
  const hasJsonBody = options.body !== undefined && options.rawBody === undefined;
  const headers = buildHeaders(options.headers, hasJsonBody);

  const response = await fetch(url.toString(), {
    method,
    headers,
    credentials: "include",
    signal: options.signal,
    body: options.rawBody ?? (hasJsonBody ? JSON.stringify(options.body) : undefined),
  });

  const text = await response.text();
  let parsed: unknown = null;
  if (text.length > 0) {
    try {
      parsed = JSON.parse(text);
    } catch {
      if (!response.ok) {
        throw new BomcadApiError(response.status, "HTTP_ERROR", "The server answered with an error and no explanation.");
      }
      return text as unknown as T;
    }
  }

  if (!response.ok) {
    const errObj =
      parsed && typeof parsed === "object" && "error" in parsed
        ? (parsed as { error?: Partial<ApiErrorShape> }).error
        : undefined;
    throw new BomcadApiError(
      response.status,
      errObj?.code ?? `HTTP_${response.status}`,
      errObj?.message ?? "The server answered with an error and no explanation.",
      errObj?.details ?? null,
    );
  }

  if (parsed && typeof parsed === "object" && "ok" in parsed) {
    const envelope = parsed as { ok: boolean; data?: T; error?: Partial<ApiErrorShape> };
    if (envelope.ok) {
      return envelope.data as T;
    }
    throw new BomcadApiError(
      response.status,
      envelope.error?.code ?? "API_ERROR",
      envelope.error?.message ?? "The server turned the request down without saying why.",
      envelope.error?.details ?? null,
    );
  }

  return parsed as T;
}

export async function apiDownloadBinary(
  path: string,
  options: {
    method?: "GET" | "POST";
    body?: unknown;
    query?: Record<string, string | number | boolean | undefined | null>;
    accept?: string;
  } = {},
): Promise<{ blob: Blob; filename: string; sha256: string | null }> {
  const base = getApiBaseUrl();
  const normalizedPath = path.startsWith("/") ? path : `/${path}`;
  const originFallback =
    typeof window !== "undefined" &&
    window.location.origin &&
    window.location.origin !== "null"
      ? window.location.origin
      : "http://localhost";
  const url = new URL(`${base}${normalizedPath}`, originFallback);

  if (options.query) {
    for (const [key, val] of Object.entries(options.query)) {
      if (val !== undefined && val !== null && val !== "") {
        url.searchParams.set(key, String(val));
      }
    }
  }

  const method = options.method ?? "GET";
  const headers = buildHeaders(
    { Accept: options.accept ?? "application/pdf, application/zip, application/octet-stream" },
    options.body !== undefined,
  );

  const response = await fetch(url.toString(), {
    method,
    headers,
    credentials: "include",
    body: options.body !== undefined ? JSON.stringify(options.body) : undefined,
  });

  if (!response.ok) {
    let code = `HTTP_${response.status}`;
    let message = response.statusText || "Download failed";
    let details: unknown = null;
    try {
      const json = (await response.json()) as { error?: Partial<ApiErrorShape> };
      if (json.error) {
        code = json.error.code ?? code;
        message = json.error.message ?? message;
        details = json.error.details ?? null;
      }
    } catch {
      // Non-JSON error body
    }
    throw new BomcadApiError(response.status, code, message, details);
  }

  const blob = await response.blob();
  const cd = response.headers.get("content-disposition") ?? "";
  const match = /filename="?([^"]+)"?/i.exec(cd);
  const filename = match?.[1] ?? "bomcad-download.bin";
  const sha256 = response.headers.get("x-bomcad-sha256");
  return { blob, filename, sha256 };
}

/**
 * Discovers any desktop/local loopback token from Tauri v2 (`get_local_server_info`),
 * `window.__BOMCAD_LOOPBACK_TOKEN__`, query string (`?loopback_token=...`), or URL fragment
 * (`#loopback_token=...`), exchanges it for an HttpOnly session cookie via
 * `/api/auth/loopback-exchange`, and scrubs the token from the browser URL bar.
 */
const LOOPBACK_SESSION_KEY = "bomcad.loopbackSession";

/**
 * Whether this browser was signed in by the one-time link the server prints. The link's token is
 * scrubbed from the address after it is exchanged, so a reload carries only the session cookie.
 */
export function hadLoopbackSession(): boolean {
  try {
    return localStorage.getItem(LOOPBACK_SESSION_KEY) === "1";
  } catch {
    return false;
  }
}

export function forgetLoopbackSession(): void {
  try {
    localStorage.removeItem(LOOPBACK_SESSION_KEY);
  } catch {
    // Storage may be unavailable; the server's cookie still decides.
  }
}

export async function attemptLoopbackExchange(): Promise<{
  exchanged: boolean;
  user?: { user_id: string; email: string; display_name: string };
  tenants?: string[];
  pendingDeepLink?: string | null;
}> {
  if (typeof window === "undefined") return { exchanged: false };

  let pendingDeepLink: string | null = null;
  if (isTauriRuntime()) {
    const tauriBoot = await bootstrapTauriDesktop();
    pendingDeepLink = tauriBoot.pendingDeepLink ?? null;
  }

  let token = window.__BOMCAD_LOOPBACK_TOKEN__?.trim() || "";
  const url = new URL(window.location.href);
  if (!token) {
    token = url.searchParams.get("loopback_token")?.trim() || "";
  }
  if (!token && url.hash) {
    const hashParams = new URLSearchParams(url.hash.replace(/^#/, ""));
    token = hashParams.get("loopback_token")?.trim() || "";
  }
  if (!token) return { exchanged: false, pendingDeepLink };

  try {
    const res = await apiRequest<{
      user: { user_id: string; email: string; display_name: string };
      tenants: string[];
    }>("/auth/loopback-exchange", {
      method: "POST",
      body: { token },
    });

    try {
      localStorage.setItem(LOOPBACK_SESSION_KEY, "1");
    } catch {
      // Storage may be unavailable; this load is still signed in.
    }
    // Scrub sensitive loopback token from the address bar immediately.
    if (url.searchParams.has("loopback_token")) {
      url.searchParams.delete("loopback_token");
      window.history.replaceState({}, "", url.toString());
    }
    return { exchanged: true, user: res.user, tenants: res.tenants, pendingDeepLink };
  } catch {
    return { exchanged: false, pendingDeepLink };
  }
}

export interface AuthMeResponse {
  user?: { user_id: string; email: string; display_name: string };
  user_id?: string;
  email?: string;
  display_name?: string;
  auth_method?: string;
  auth_mode?: string;
  is_agent?: boolean;
  is_local_owner?: boolean;
  default_capabilities?: Partial<CapabilityMap>;
  memberships?: AuthTenantMembership[];
  tenants?: string[];
}

export interface IntegrationAdapterStatus {
  id?: string;
  name?: string;
  provider?: string;
  category?: string;
  configured: boolean;
  ready?: boolean;
  status?: string;
  reason?: string;
  env_vars?: string[];
  [key: string]: unknown;
}

export interface IntegrationsStatusResponse {
  tenant: string;
  company: string;
  adapter_count: number;
  configured_count: number;
  adapters: IntegrationAdapterStatus[];
}

export interface OverviewResponse {
  tenant?: string;
  company?: string;
  area?: string;
  as_of?: string;
  // Flat compat keys (C11)
  pending_proposals?: number;
  verified_proposals?: number;
  md07_exceptions?: number;
  shortages?: number;
  pm_outages?: number;
  coc_blocked_count?: number;
  remnant_count?: number;
  checking_cash?: string;
  accounts_receivable?: string;
  accounts_payable?: string;
  credit_card_balance?: string;
  net_income?: string;
  open_invoices?: number;
  open_bills?: number;
  // Canonical nested v2 keys (C11)
  proposals?: {
    pending_count?: number;
    total_count?: number;
    pending_by_area?: Record<string, number>;
  };
  maintenance?: {
    active_breakdowns_count?: number;
  };
  quality?: {
    coc_blocked_count?: number;
  };
  mrp?: {
    md07_exceptions?: number;
  };
  inventory?: {
    remnant_count?: number;
  };
  books?: {
    currency?: string;
    cash_balance?: string;
    checking_balance?: string;
    processor_balance?: string;
    credit_card_balance?: string;
    ar_open_total?: string;
    ar_overdue_total?: string;
    ar_open_invoice_count?: number;
    ap_open_total?: string;
    ap_overdue_total?: string;
    ap_open_bill_count?: number;
    total_assets?: string;
    total_liabilities?: string;
    total_equity?: string;
    ytd_net_income?: string;
    ledger_balanced?: boolean;
  };
  alerts?: Array<{
    id?: string;
    severity?: string;
    title: string;
    detail?: string;
    destination?: string;
  }>;
  [key: string]: unknown;
}

export interface HanaCoverageResponse {
  tables_discovered?: number;
  tables_imported?: number;
  columns_mapped_first_class?: number;
  columns_preserved_as_extensions?: number;
  tables_unmapped?: Array<Record<string, unknown>>;
  custom_tables?: Array<Record<string, unknown>>;
  pii_masked?: boolean;
  mandt?: string;
  checksums?: Record<string, unknown>;
  [key: string]: unknown;
}

export interface HanaLineageResponse {
  sap_table?: string;
  sap_key?: string;
  mandt?: string;
  scaling_note?: string;
  raw_columns?: Record<string, unknown>;
  zz_extensions?: Record<string, string>;
  [key: string]: unknown;
}

export interface HanaExtensionSearchResponse {
  query?: string;
  matches?: Array<Record<string, unknown>>;
  custom_table_matches?: Array<Record<string, unknown>>;
  [key: string]: unknown;
}

export interface HanaCompareSourceResponse {
  variance?: string | number;
  checksums?: Array<Record<string, unknown>> | Record<string, unknown>;
  local_delta_count?: number;
  local_deltas?: Array<Record<string, unknown>>;
  [key: string]: unknown;
}

export interface HanaValidatePlantOrderRequest {
  material: string;
  plant: string;
  order_type?: "PO" | "WO" | "SO";
  qty?: string;
}

export interface HealthResponse {
  status: string;
  version?: string;
  needs_setup?: boolean;
  [key: string]: unknown;
}

export interface CreateSpecialOrderEcoRequest {
  company?: string;
  part_id: string;
  from_rev?: string;
  to_rev?: string;
  title: string;
  reason?: string;
  sales_order_id?: string;
  customer_id?: string;
  before_file_id?: string;
  cad_file_id?: string;
  priority?: string;
  notes?: string;
}

function withLocalDay<T extends object>(fields?: T) {
  return { ...fields, utc_offset_minutes: -new Date().getTimezoneOffset() };
}

export const bomcadApi = {
  // Health & Auth
  health: async (): Promise<HealthResponse> => {
    const res = await apiRequest<unknown>("/status");
    if (
      !res ||
      typeof res !== "object" ||
      typeof (res as { status?: unknown }).status !== "string"
    ) {
      throw new BomcadApiError(503, "NON_API_RESPONSE", "Something other than a Bomcad server answered at this address.");
    }
    return res as HealthResponse;
  },
  authMe: () => apiRequest<AuthMeResponse>("/auth/me"),
  /** Sets the signed-in person's name; answers with the same identity as `authMe`. */
  updateMe: (displayName: string) =>
    apiRequest<AuthMeResponse>("/auth/me", { method: "PATCH", body: { display_name: displayName } }),
  login: (email: string, password: string) =>
    apiRequest<{ user: { user_id: string; email: string; display_name: string }; tenants: string[] }>(
      "/auth/login",
      { method: "POST", body: { email, password } },
    ),
  register: (email: string, displayName: string, password: string, code?: string) =>
    apiRequest<{ user: { user_id: string; email: string; display_name: string } }>("/auth/register", {
      method: "POST",
      body: { email, display_name: displayName, password, access_code: code },
    }),
  logout: () => {
    forgetLoopbackSession();
    return apiRequest<{ logged_out: boolean }>("/auth/logout", { method: "POST" });
  },

  // Tenants & Overview (Scope Level 2)
  listTenants: () => apiRequest<{ tenants: TenantSummary[] }>("/tenants"),
  createTenant: (payload: {
    slug: string;
    legal_name: string;
    company_code: string;
    business_profile: BusinessProfile;
    currency: string;
    fiscal_year_start_month: number;
    country_iso2: string;
  }) =>
    apiRequest<{ slug: string; coa_accounts_seeded: number; health: TenantSummary }>("/tenants", {
      method: "POST",
      body: payload,
    }),
  seedSampleTenant: (body: SeedSampleTenantRequest) =>
    apiRequest<SeedSampleTenantResponse>("/tenants/seed-sample", {
      method: "POST",
      body: withLocalDay(body),
    }),
  fetchBinary: async (pathOrUrl: string): Promise<ArrayBuffer> => {
    const base = getApiBaseUrl();
    const originFallback =
      typeof window !== "undefined" &&
      window.location.origin &&
      window.location.origin !== "null"
        ? window.location.origin
        : "http://localhost";

    let targetUrl: string;
    if (/^https?:\/\//i.test(pathOrUrl)) {
      targetUrl = pathOrUrl;
    } else if (pathOrUrl.startsWith("/api/")) {
      const rest = pathOrUrl.slice("/api".length);
      targetUrl = new URL(`${base}${rest}`, originFallback).toString();
    } else if (pathOrUrl.startsWith("/")) {
      targetUrl = new URL(`${base}${pathOrUrl}`, originFallback).toString();
    } else {
      targetUrl = new URL(`${base}/${pathOrUrl}`, originFallback).toString();
    }

    const headers = new Headers();
    headers.set("Accept", "*/*");
    const token = getStoredBearerToken();
    if (token) {
      headers.set("Authorization", `Bearer ${token}`);
    }

    const response = await fetch(targetUrl, {
      method: "GET",
      headers,
      credentials: "include",
    });

    if (!response.ok) {
      let code = `HTTP_${response.status}`;
      let message = response.statusText || "Download failed";
      let details: unknown = null;
      try {
        const json = (await response.json()) as { error?: Partial<ApiErrorShape> };
        if (json.error) {
          code = json.error.code ?? code;
          message = json.error.message ?? message;
          details = json.error.details ?? null;
        }
      } catch {
        // Non-JSON error body
      }
      throw new BomcadApiError(response.status, code, message, details);
    }

    return await response.arrayBuffer();
  },
  getTenant: (tenant: string) => apiRequest<TenantSummary>(`/tenants/${encodeURIComponent(tenant)}`),
  getOverview: (
    tenant: string,
    query?: { area?: string; company?: string; plant?: string },
  ) =>
    apiRequest<OverviewResponse>(`/tenants/${encodeURIComponent(tenant)}/overview`, {
      query,
    }),
  downloadTenantBackup: async (tenant: string): Promise<TenantBackupDownload> => {
    const base = getApiBaseUrl();
    const originFallback =
      typeof window !== "undefined" &&
      window.location.origin &&
      window.location.origin !== "null"
        ? window.location.origin
        : "http://localhost";
    const url = new URL(
      `${base}/tenants/${encodeURIComponent(tenant)}/backup`,
      originFallback,
    );
    const headers = buildHeaders(
      { Accept: "application/gzip, application/octet-stream" },
      false,
    );
    const response = await fetch(url.toString(), {
      method: "GET",
      headers,
      credentials: "include",
    });
    if (!response.ok) {
      let code = `HTTP_${response.status}`;
      let message = response.statusText || "Backup download failed";
      let details: unknown = null;
      try {
        const json = (await response.json()) as { error?: Partial<ApiErrorShape> };
        if (json.error) {
          code = json.error.code ?? code;
          message = json.error.message ?? message;
          details = json.error.details ?? null;
        }
      } catch {
        // Non-JSON error body
      }
      throw new BomcadApiError(response.status, code, message, details);
    }
    const bytes = await response.arrayBuffer();
    const contentType = response.headers.get("content-type") || "application/gzip";
    const cd = response.headers.get("content-disposition") ?? "";
    const match = /filename="?([^"]+)"?/i.exec(cd);
    const filename = match?.[1] ?? `${tenant}-backup.tar.gz`;
    const sha256 = response.headers.get("x-bomcad-sha256");
    const blob = new Blob([bytes], { type: contentType });
    return { blob, bytes, filename, contentType, sha256 };
  },
  restoreTenantBackup: (tenant: string, file: File) => {
    const formData = new FormData();
    formData.append("file", file);
    return apiRequest<BackupRestoreResponse>(
      `/tenants/${encodeURIComponent(tenant)}/backups/restore`,
      {
        method: "POST",
        rawBody: formData,
      },
    );
  },

  // Master Data (21 entity kinds + Chart of Accounts)
  listMaster: <T = Record<string, unknown>>(
    tenant: string,
    kind: MasterEntitySlug,
    query?: { company?: string; search?: string; include_archived?: boolean; limit?: number; offset?: number },
  ) =>
    apiRequest<{
      items: Array<{ id: string; version: number; archived: boolean; data: T }>;
      total: number;
    }>(`/tenants/${encodeURIComponent(tenant)}/master/${kind}`, { query }),
  createMaster: (tenant: string, kind: MasterEntitySlug, payload: Record<string, unknown>) =>
    apiRequest<{ id: string; version: number; data: Record<string, unknown> }>(
      `/tenants/${encodeURIComponent(tenant)}/master/${kind}`,
      { method: "POST", body: payload },
    ),
  updateMaster: (
    tenant: string,
    kind: MasterEntitySlug,
    id: string,
    expectedVersion: number,
    payload: Record<string, unknown>,
  ) =>
    apiRequest<{ id: string; version: number; data: Record<string, unknown> }>(
      `/tenants/${encodeURIComponent(tenant)}/master/${kind}/${encodeURIComponent(id)}`,
      {
        method: "PUT",
        headers: { "If-Match": String(expectedVersion) },
        body: { expected_version: expectedVersion, data: payload },
      },
    ),
  archiveMaster: (tenant: string, kind: MasterEntitySlug, id: string, expectedVersion?: number) =>
    apiRequest<{ archived: boolean }>(
      `/tenants/${encodeURIComponent(tenant)}/master/${kind}/${encodeURIComponent(id)}`,
      { method: "DELETE", query: { expected_version: expectedVersion } },
    ),
  listAccounts: (tenant: string, company?: string) =>
    apiRequest<{ accounts: Array<Record<string, unknown>> }>(
      `/tenants/${encodeURIComponent(tenant)}/master/accounts`,
      { query: { company } },
    ),
  getItemWhereUsed: (tenant: string, itemId: string, company?: string) =>
    apiRequest<ItemWhereUsedResponse>(
      `/tenants/${encodeURIComponent(tenant)}/master/items/${encodeURIComponent(itemId)}/where-used`,
      { query: company ? { company } : undefined },
    ),
  listTenantMembers: (tenant: string) =>
    apiRequest<ListTenantMembersResponse>(
      `/tenants/${encodeURIComponent(tenant)}/members`,
    ),
  addTenantMember: (tenant: string, body: AddTenantMemberRequest) =>
    apiRequest<AddTenantMemberResponse>(
      `/tenants/${encodeURIComponent(tenant)}/members`,
      { method: "POST", body },
    ),
  updateTenantMember: (tenant: string, userId: string, body: UpdateTenantMemberRequest) =>
    apiRequest<{ member: TenantMemberDto }>(
      `/tenants/${encodeURIComponent(tenant)}/members/${encodeURIComponent(userId)}`,
      { method: "PUT", body },
    ),
  removeTenantMember: (tenant: string, userId: string) =>
    apiRequest<RemoveTenantMemberResponse>(
      `/tenants/${encodeURIComponent(tenant)}/members/${encodeURIComponent(userId)}`,
      { method: "DELETE" },
    ),

  // Finance & Books
  getStatements: (
    tenant: string,
    query: { basis?: "cash" | "accrual"; from?: string; to?: string; company?: string },
  ) =>
    apiRequest<Record<string, unknown>>(
      `/tenants/${encodeURIComponent(tenant)}/finance/statements`,
      { query },
    ),
  getTrialBalance: (tenant: string, query?: { as_of?: string; company?: string }) =>
    apiRequest<Record<string, unknown>>(
      `/tenants/${encodeURIComponent(tenant)}/finance/trial-balance`,
      { query },
    ),
  getDimensionPnl: (
    tenant: string,
    query: { dimension: string; basis?: "cash" | "accrual"; from?: string; to?: string; company?: string },
  ) =>
    apiRequest<Record<string, unknown>>(
      `/tenants/${encodeURIComponent(tenant)}/finance/dimension-pnl`,
      { query },
    ),
  postConsolidation: (tenant: string, payload: Record<string, unknown>) =>
    apiRequest<Record<string, unknown>>(
      `/tenants/${encodeURIComponent(tenant)}/finance/consolidation`,
      { method: "POST", body: payload },
    ),
  get1099Summary: (tenant: string, query?: { year?: number; company?: string }) =>
    apiRequest<Record<string, unknown>>(
      `/tenants/${encodeURIComponent(tenant)}/finance/1099-summary`,
      { query },
    ),
  booksOp: <T = Record<string, unknown>>(
    tenant: string,
    op: string,
    payload: Record<string, unknown> = {},
  ) =>
    apiRequest<T>(`/tenants/${encodeURIComponent(tenant)}/books/op/${encodeURIComponent(op)}`, {
      method: "POST",
      body: payload,
    }),
  getCompanyBranding: (tenant: string, company?: string) =>
    apiRequest<CompanyBrandingDto>(
      `/tenants/${encodeURIComponent(tenant)}/books/op/books.company.branding`,
      { method: "POST", body: company ? { company } : {} },
    ),
  setCompanyBranding: (tenant: string, body: UpdateCompanyBrandingRequest) =>
    apiRequest<CompanyBrandingDto>(
      `/tenants/${encodeURIComponent(tenant)}/books/op/books.company.branding.set`,
      { method: "POST", body },
    ),
  updateBooksAccount: (tenant: string, body: BooksUpdateAccountRequest) =>
    apiRequest<BooksAccountDto>(
      `/tenants/${encodeURIComponent(tenant)}/books/op/books.accounts.update`,
      { method: "POST", body },
    ),
  getPaperReconcileStatus: (tenant: string, body: PaperReconcileStatusRequest) =>
    apiRequest<PaperReconcileStatusReport>(
      `/tenants/${encodeURIComponent(tenant)}/books/op/books.reconcile.paper_status`,
      { method: "POST", body },
    ),
  togglePaperReconcile: (tenant: string, body: PaperReconcileToggleRequest) =>
    apiRequest<PaperReconcileToggleResult>(
      `/tenants/${encodeURIComponent(tenant)}/books/op/books.reconcile.paper_toggle`,
      { method: "POST", body },
    ),
  completePaperReconcile: (tenant: string, body: PaperReconcileCompleteRequest) =>
    apiRequest<PaperReconcileStatusReport>(
      `/tenants/${encodeURIComponent(tenant)}/books/op/books.reconcile.paper_complete`,
      { method: "POST", body },
    ),
  getPaperReconcileHistory: (tenant: string, accountCode?: string, company?: string) =>
    apiRequest<PaperReconcileHistoryItem[]>(
      `/tenants/${encodeURIComponent(tenant)}/books/op/books.reconcile.paper_history`,
      {
        method: "POST",
        body: {
          ...(accountCode ? { account_code: accountCode } : {}),
          ...(company ? { company } : {}),
        },
      },
    ),
  reopenPaperReconcile: (
    tenant: string,
    reconciliationId: string,
    reason?: string,
    company?: string,
  ) =>
    apiRequest<PaperReconcileHistoryItem>(
      `/tenants/${encodeURIComponent(tenant)}/books/op/books.reconcile.paper_reopen`,
      {
        method: "POST",
        body: {
          reconciliation_id: reconciliationId,
          ...(reason !== undefined ? { reason } : {}),
          ...(company ? { company } : {}),
        },
      },
    ),
  listEnterpriseAcres: (tenant: string, company?: string) =>
    apiRequest<EnterpriseAcresRecord[]>(
      `/tenants/${encodeURIComponent(tenant)}/books/op/books.ag.enterprise_acres.list`,
      { method: "POST", body: company ? { company } : {} },
    ),
  setEnterpriseAcres: (
    tenant: string,
    enterprise: string,
    acres: string | number,
    company?: string,
  ) =>
    apiRequest<EnterpriseAcresRecord>(
      `/tenants/${encodeURIComponent(tenant)}/books/op/books.ag.enterprise_acres.set`,
      {
        method: "POST",
        body: {
          enterprise,
          acres,
          ...(company ? { company } : {}),
        },
      },
    ),
  listClosedPeriods: (tenant: string, company?: string) =>
    apiRequest<string[]>(
      `/tenants/${encodeURIComponent(tenant)}/books/op/books.periods.list_closed`,
      { method: "POST", body: company ? { company } : {} },
    ),
  lockTaxYear: (tenant: string, year: number, company?: string) =>
    apiRequest<LockTaxYearReport>(
      `/tenants/${encodeURIComponent(tenant)}/books/op/books.periods.lock_year`,
      {
        method: "POST",
        body: {
          year,
          ...(company ? { company } : {}),
        },
      },
    ),
  listAgGrainBins: (tenant: string, company?: string) =>
    apiRequest<AgGrainBinSummary[]>(
      `/tenants/${encodeURIComponent(tenant)}/books/op/books.ag.grain.bins.list`,
      { method: "POST", body: company ? { company } : {} },
    ),
  depositAgGrainBin: (tenant: string, body: AgGrainBinDepositRequest) =>
    apiRequest<AgGrainBinDepositRecord>(
      `/tenants/${encodeURIComponent(tenant)}/books/op/books.ag.grain.bin.deposit`,
      { method: "POST", body },
    ),
  listAgGrainContracts: (tenant: string, company?: string) =>
    apiRequest<AgGrainContractRecord[]>(
      `/tenants/${encodeURIComponent(tenant)}/books/op/books.ag.grain.contracts.list`,
      { method: "POST", body: company ? { company } : {} },
    ),
  upsertAgGrainContract: (tenant: string, body: AgGrainContractRequest) =>
    apiRequest<AgGrainContractRecord>(
      `/tenants/${encodeURIComponent(tenant)}/books/op/books.ag.grain.contract.upsert`,
      { method: "POST", body },
    ),
  listAgGrainTickets: (tenant: string, params?: { company?: string; tax_year?: number; year?: number }) =>
    apiRequest<AgGrainScaleTicketRecord[]>(
      `/tenants/${encodeURIComponent(tenant)}/books/op/books.ag.grain.tickets.list`,
      { method: "POST", body: params ?? {} },
    ),
  recordAgGrainTicket: (tenant: string, body: AgGrainScaleTicketRequest) =>
    apiRequest<AgGrainScaleTicketRecord>(
      `/tenants/${encodeURIComponent(tenant)}/books/op/books.ag.grain.ticket.record`,
      { method: "POST", body },
    ),
  listAgPatronage: (tenant: string, params?: { company?: string; tax_year?: number; year?: number }) =>
    apiRequest<AgPatronageDividendRecord[]>(
      `/tenants/${encodeURIComponent(tenant)}/books/op/books.ag.patronage.list`,
      { method: "POST", body: params ?? {} },
    ),
  recordAgPatronage: (tenant: string, body: AgPatronageDividendRequest) =>
    apiRequest<AgPatronageDividendRecord>(
      `/tenants/${encodeURIComponent(tenant)}/books/op/books.ag.patronage.record`,
      { method: "POST", body },
    ),
  redeemAgPatronage: (tenant: string, body: AgRedeemCoopEquityRequest) =>
    apiRequest<AgCoopEquityRedemptionRecord>(
      `/tenants/${encodeURIComponent(tenant)}/books/op/books.ag.patronage.redeem`,
      { method: "POST", body },
    ),
  listAgPatronageRedemptions: (
    tenant: string,
    params?: { company?: string; tax_year?: number; year?: number },
  ) =>
    apiRequest<AgCoopEquityRedemptionRecord[]>(
      `/tenants/${encodeURIComponent(tenant)}/books/op/books.ag.patronage.redemptions.list`,
      { method: "POST", body: params ?? {} },
    ),
  listAgCccLoans: (tenant: string, company?: string) =>
    apiRequest<AgCccLoanRecord[]>(
      `/tenants/${encodeURIComponent(tenant)}/books/op/books.ag.ccc_loan.list`,
      { method: "POST", body: company ? { company } : {} },
    ),
  recordAgCccLoan: (tenant: string, body: AgCccLoanRequest) =>
    apiRequest<AgCccLoanRecord>(
      `/tenants/${encodeURIComponent(tenant)}/books/op/books.ag.ccc_loan.record`,
      { method: "POST", body },
    ),
  settleAgCccLoan: (tenant: string, body: AgSettleCccLoanRequest) =>
    apiRequest<AgCccLoanSettlementRecord>(
      `/tenants/${encodeURIComponent(tenant)}/books/op/books.ag.ccc_loan.settle`,
      { method: "POST", body },
    ),
  listAgCccLoanSettlements: (tenant: string, params?: { company?: string; loan_id?: string }) =>
    apiRequest<AgCccLoanSettlementRecord[]>(
      `/tenants/${encodeURIComponent(tenant)}/books/op/books.ag.ccc_loan.settlements.list`,
      { method: "POST", body: params ?? {} },
    ),
  listAgCropShareLeases: (tenant: string, company?: string) =>
    apiRequest<AgCropShareLeaseRecord[]>(
      `/tenants/${encodeURIComponent(tenant)}/books/op/books.ag.crop_share.list`,
      { method: "POST", body: company ? { company } : {} },
    ),
  upsertAgCropShareLease: (tenant: string, body: AgCropShareLeaseRequest) =>
    apiRequest<AgCropShareLeaseRecord>(
      `/tenants/${encodeURIComponent(tenant)}/books/op/books.ag.crop_share.lease.upsert`,
      { method: "POST", body },
    ),
  recordAgCropShareSplit: (tenant: string, body: AgCropShareSplitRequest) =>
    apiRequest<AgCropShareSplitRecord>(
      `/tenants/${encodeURIComponent(tenant)}/books/op/books.ag.crop_share.record`,
      { method: "POST", body },
    ),
  listAgCropShareSplits: (
    tenant: string,
    params?: { company?: string; lease_id?: string; tax_year?: number; year?: number },
  ) =>
    apiRequest<AgCropShareSplitRecord[]>(
      `/tenants/${encodeURIComponent(tenant)}/books/op/books.ag.crop_share.splits.list`,
      { method: "POST", body: params ?? {} },
    ),
  getAgCropShareStatement: (
    tenant: string,
    params: { company?: string; lease_id: string; tax_year?: number; year?: number },
  ) =>
    apiRequest<AgCropShareLandlordStatement>(
      `/tenants/${encodeURIComponent(tenant)}/books/op/books.ag.crop_share.statement`,
      { method: "POST", body: params },
    ),
  getAgCropShareSummary: (
    tenant: string,
    params?: { company?: string; tax_year?: number; year?: number },
  ) =>
    apiRequest<AgCropShareLandlordStatement[]>(
      `/tenants/${encodeURIComponent(tenant)}/books/op/books.ag.crop_share.summary`,
      { method: "POST", body: params ?? {} },
    ),
  downloadCpaZip: (
    tenant: string,
    query: { from?: string; to?: string; profile?: string; company?: string; extended?: boolean },
  ) =>
    apiDownloadBinary(`/tenants/${encodeURIComponent(tenant)}/exports/accountant/download`, {
      method: "GET",
      query,
      accept: "application/zip",
    }),
  importCpaAdjustments: (tenant: string, csvText: string, company?: string) =>
    apiRequest<{ posted_count: number; entry_ids: string[] }>(
      `/tenants/${encodeURIComponent(tenant)}/exports/accountant/adjustments`,
      { method: "POST", body: { csv_text: csvText, company } },
    ),
  getFinanceJournal: (tenant: string, params?: FinanceJournalQuery) =>
    apiRequest<FinanceJournalResponse>(
      `/tenants/${encodeURIComponent(tenant)}/finance/journal`,
      { query: params },
    ),
  postManualJournal: (tenant: string, payload: Record<string, unknown>) =>
    apiRequest<Record<string, unknown>>(`/tenants/${encodeURIComponent(tenant)}/finance/journal`, {
      method: "POST",
      body: payload,
    }),
  reverseJournal: (tenant: string, id: string, payload: Record<string, unknown> = {}) =>
    apiRequest<Record<string, unknown>>(
      `/tenants/${encodeURIComponent(tenant)}/finance/journal/${encodeURIComponent(id)}/reverse`,
      { method: "POST", body: payload },
    ),
  closePeriod: (tenant: string, period: string, payload: Record<string, unknown> = {}) =>
    apiRequest<Record<string, unknown>>(
      `/tenants/${encodeURIComponent(tenant)}/finance/periods/${encodeURIComponent(period)}/close`,
      { method: "POST", body: payload },
    ),
  reopenPeriod: (tenant: string, period: string, payload: Record<string, unknown> = {}) =>
    apiRequest<Record<string, unknown>>(
      `/tenants/${encodeURIComponent(tenant)}/finance/periods/${encodeURIComponent(period)}/reopen`,
      { method: "POST", body: payload },
    ),
  getPayrollFilingSummary: (tenant: string, query?: { year?: number; company?: string }) =>
    apiRequest<PayrollFilingSummaryResponse>(
      `/tenants/${encodeURIComponent(tenant)}/finance/payroll-filing-summary`,
      { query },
    ),
  export1099IrisFinance: (
    tenant: string,
    payload: Finance1099IrisRequest | Record<string, unknown> = {},
  ) =>
    apiRequest<Finance1099IrisResponse>(
      `/tenants/${encodeURIComponent(tenant)}/finance/1099-iris`,
      { method: "POST", body: payload },
    ),

  // MRP / APS / Planning / Maintenance
  getMd04: (tenant: string, query?: { plant?: string; company?: string; planning_date?: string }) =>
    apiRequest<Record<string, unknown>>(`/tenants/${encodeURIComponent(tenant)}/mrp/md04`, { query }),
  getMd07: (
    tenant: string,
    query?: { controller?: string; plant?: string; company?: string; planning_date?: string },
  ) =>
    apiRequest<Record<string, unknown>>(`/tenants/${encodeURIComponent(tenant)}/mrp/md07`, { query }),
  runMrp: (tenant: string, payload: RunMrpRequest) =>
    apiRequest<Record<string, unknown>>(`/tenants/${encodeURIComponent(tenant)}/mrp/run`, {
      method: "POST",
      body: payload,
    }),
  getMrpPegging: (tenant: string, docId: string, query?: { company?: string }) =>
    apiRequest<MrpPeggingResponse>(
      `/tenants/${encodeURIComponent(tenant)}/mrp/pegging/${encodeURIComponent(docId)}`,
      { query },
    ),
  listMrpExceptionTriage: (tenant: string, query?: { company?: string; plant?: string }) =>
    apiRequest<{ triage: MrpExceptionTriageRecord[] }>(
      `/tenants/${encodeURIComponent(tenant)}/mrp/exceptions/triage`,
      { query },
    ),
  saveMrpExceptionTriage: (tenant: string, payload: SaveMrpExceptionTriageRequest) =>
    apiRequest<{ triage: MrpExceptionTriageRecord }>(
      `/tenants/${encodeURIComponent(tenant)}/mrp/exceptions/triage`,
      { method: "POST", body: payload },
    ),
  executeMrpException: (tenant: string, payload: ExecuteMrpExceptionRequest) =>
    apiRequest<Record<string, unknown>>(
      `/tenants/${encodeURIComponent(tenant)}/mrp/exceptions/execute`,
      { method: "POST", body: payload },
    ),
  getMrpCm25: (tenant: string, query?: { company?: string; plant?: string; planning_date?: string }) =>
    apiRequest<MrpCm25Response>(`/tenants/${encodeURIComponent(tenant)}/mrp/cm25`, { query }),
  dispatchMrpCm25: (tenant: string, payload: DispatchMrpCm25Request | Record<string, unknown>) =>
    apiRequest<Record<string, unknown>>(`/tenants/${encodeURIComponent(tenant)}/mrp/cm25/dispatch`, {
      method: "POST",
      body: payload,
    }),
  runWhatIf: (tenant: string, payload: Record<string, unknown>) =>
    apiRequest<Record<string, unknown>>(`/tenants/${encodeURIComponent(tenant)}/mrp/what-if`, {
      method: "POST",
      body: payload,
    }),
  convertPlannedOrder: (tenant: string, plannedOrderId: string, payload: Record<string, unknown>) =>
    apiRequest<Record<string, unknown>>(
      `/tenants/${encodeURIComponent(tenant)}/mrp/planned-orders/${encodeURIComponent(plannedOrderId)}/convert`,
      { method: "POST", body: payload },
    ),
  firmPlannedOrder: (
    tenant: string,
    plannedOrderId: string,
    payload: Record<string, unknown> = {},
  ) =>
    apiRequest<Record<string, unknown>>(
      `/tenants/${encodeURIComponent(tenant)}/mrp/planned-orders/${encodeURIComponent(plannedOrderId)}/firm`,
      { method: "POST", body: payload },
    ),
  unfirmPlannedOrder: (
    tenant: string,
    plannedOrderId: string,
    payload: Record<string, unknown> = {},
  ) =>
    apiRequest<Record<string, unknown>>(
      `/tenants/${encodeURIComponent(tenant)}/mrp/planned-orders/${encodeURIComponent(plannedOrderId)}/unfirm`,
      { method: "POST", body: payload },
    ),
  splitPlannedOrder: (
    tenant: string,
    plannedOrderId: string,
    payload: SplitPlannedOrderRequest | Record<string, unknown>,
  ) =>
    apiRequest<Record<string, unknown>>(
      `/tenants/${encodeURIComponent(tenant)}/mrp/planned-orders/${encodeURIComponent(plannedOrderId)}/split`,
      { method: "POST", body: payload },
    ),
  batchConvertPlannedOrders: (tenant: string, payload: BatchConvertPlannedOrdersRequest) =>
    apiRequest<Record<string, unknown>>(
      `/tenants/${encodeURIComponent(tenant)}/mrp/planned-orders/batch-convert`,
      { method: "POST", body: payload },
    ),
  listBreakdowns: (
    tenant: string,
    query?: { company?: string; plant?: string; active_only?: boolean },
  ) =>
    apiRequest<{ breakdowns: Array<Record<string, unknown>> }>(
      `/tenants/${encodeURIComponent(tenant)}/maintenance/breakdowns`,
      { query },
    ),
  postMaintenanceBreakdown: (tenant: string, payload: Record<string, unknown>) =>
    apiRequest<Record<string, unknown>>(
      `/tenants/${encodeURIComponent(tenant)}/maintenance/breakdowns`,
      { method: "POST", body: payload },
    ),
  resolveBreakdown: (
    tenant: string,
    breakdownId: string,
    payload: { resolved_at?: string; note?: string } = {},
  ) =>
    apiRequest<Record<string, unknown>>(
      `/tenants/${encodeURIComponent(tenant)}/maintenance/breakdowns/${encodeURIComponent(breakdownId)}/resolve`,
      { method: "POST", body: payload },
    ),

  // Ledger, Remnants, MES, Ops / Procure / Sales Execution, Landed Cost
  getStockLedger: (tenant: string, query?: { company?: string; plant?: string; part_id?: string }) =>
    apiRequest<Record<string, unknown>>(`/tenants/${encodeURIComponent(tenant)}/ledger/stock`, {
      query,
    }),
  getLedgerMovements: (tenant: string, params?: LedgerMovementsQuery) =>
    apiRequest<LedgerMovementsResponse>(
      `/tenants/${encodeURIComponent(tenant)}/ledger/movements`,
      { query: params },
    ),
  getLedgerReconcile: (tenant: string, company?: string) =>
    apiRequest<LedgerReconcileResponse>(
      `/tenants/${encodeURIComponent(tenant)}/ledger/reconcile`,
      { query: company ? { company } : undefined },
    ),
  postOpeningStock: (tenant: string, body: OpenApiSchemas["OpeningStockRequest"]) =>
    apiRequest<OpenApiSchemas["OpeningStockResult"]>(`/tenants/${encodeURIComponent(tenant)}/ledger/opening-stock`, {
      method: "POST", body,
    }),
  postStockMovement: (tenant: string, payload: Record<string, unknown>) =>
    apiRequest<Record<string, unknown>>(`/tenants/${encodeURIComponent(tenant)}/ledger/movements`, {
      method: "POST",
      body: payload,
    }),
  getRemnants: (tenant: string, query?: { company?: string; plant?: string }) =>
    apiRequest<Record<string, unknown>>(`/tenants/${encodeURIComponent(tenant)}/ledger/remnants`, {
      query,
    }),
  receiveRemnant: (tenant: string, payload: ReceiveRemnantRequest | Record<string, unknown>) =>
    apiRequest<Record<string, unknown>>(
      `/tenants/${encodeURIComponent(tenant)}/ledger/remnants/receive`,
      { method: "POST", body: payload },
    ),
  cutRemnant: (tenant: string, payload: CutRemnantRequest | Record<string, unknown>) =>
    apiRequest<Record<string, unknown>>(
      `/tenants/${encodeURIComponent(tenant)}/ledger/remnants/cut`,
      { method: "POST", body: payload },
    ),
  listMesExecutions: (tenant: string, query?: { work_order_id?: string; company?: string }) =>
    apiRequest<{ executions: MesExecutionDto[] }>(
      `/tenants/${encodeURIComponent(tenant)}/mes/executions`,
      { query },
    ),
  postMesClock: (tenant: string, payload: ClockAction | Record<string, unknown>) =>
    apiRequest<Record<string, unknown>>(`/tenants/${encodeURIComponent(tenant)}/mes/clock`, {
      method: "POST",
      body: payload,
    }),
  postScrapRemake: (tenant: string, payload: ScrapAndRemakeInput | Record<string, unknown>) =>
    apiRequest<Record<string, unknown>>(
      `/tenants/${encodeURIComponent(tenant)}/ops/scrap-remake`,
      { method: "POST", body: payload },
    ),
  getWorkOrderCosting: (tenant: string, workOrderId: string, query?: { company?: string }) =>
    apiRequest<Record<string, unknown>>(
      `/tenants/${encodeURIComponent(tenant)}/ops/work-orders/${encodeURIComponent(workOrderId)}/costing`,
      { query },
    ),
  listWorkOrders: (tenant: string, query?: { company?: string; plant?: string; status?: string }) =>
    apiRequest<{ work_orders: Array<Record<string, unknown>> }>(
      `/tenants/${encodeURIComponent(tenant)}/ops/work-orders`,
      { query },
    ),
  createWorkOrder: (tenant: string, payload: CreateWorkOrderRequest | Record<string, unknown>) =>
    apiRequest<Record<string, unknown>>(`/tenants/${encodeURIComponent(tenant)}/ops/work-orders`, {
      method: "POST",
      body: payload,
    }),
  updateWorkOrderComponents: (
    tenant: string,
    woId: string,
    body: UpdateWorkOrderComponentsRequest,
  ) =>
    apiRequest<UpdateWorkOrderComponentsResponse>(
      `/tenants/${encodeURIComponent(tenant)}/ops/work-orders/${encodeURIComponent(woId)}/components`,
      { method: "PUT", body },
    ),
  getWorkOrderAvailability: (tenant: string, woId: string, company?: string) =>
    apiRequest<WorkOrderAvailabilityReport>(
      `/tenants/${encodeURIComponent(tenant)}/ops/work-orders/${encodeURIComponent(woId)}/availability`,
      { query: company ? { company } : undefined },
    ),
  releaseWorkOrder: (
    tenant: string,
    woId: string,
    body: ReleaseWorkOrderRequest = {},
  ) =>
    apiRequest<ReleaseWorkOrderResponse>(
      `/tenants/${encodeURIComponent(tenant)}/ops/work-orders/${encodeURIComponent(woId)}/release`,
      { method: "POST", body },
    ),
  kitWorkOrder: (
    tenant: string,
    id: string,
    payload: KitWorkOrderRequest | Record<string, unknown> = {},
  ) =>
    apiRequest<Record<string, unknown>>(
      `/tenants/${encodeURIComponent(tenant)}/ops/work-orders/${encodeURIComponent(id)}/kit`,
      { method: "POST", body: payload },
    ),
  returnWorkOrderRemnant: (
    tenant: string,
    id: string,
    payload: RemnantReturnRequest | Record<string, unknown>,
  ) =>
    apiRequest<Record<string, unknown>>(
      `/tenants/${encodeURIComponent(tenant)}/ops/work-orders/${encodeURIComponent(id)}/remnant-return`,
      { method: "POST", body: payload },
    ),
  sendOutsideProcess: (
    tenant: string,
    id: string,
    payload: OutsideProcessSendRequest | Record<string, unknown>,
  ) =>
    apiRequest<Record<string, unknown>>(
      `/tenants/${encodeURIComponent(tenant)}/ops/work-orders/${encodeURIComponent(id)}/outside-process/send`,
      { method: "POST", body: payload },
    ),
  receiveOutsideProcess: (
    tenant: string,
    id: string,
    payload: OutsideProcessReceiveRequest | Record<string, unknown>,
  ) =>
    apiRequest<Record<string, unknown>>(
      `/tenants/${encodeURIComponent(tenant)}/ops/work-orders/${encodeURIComponent(id)}/outside-process/receive`,
      { method: "POST", body: payload },
    ),
  confirmWorkOrder: (tenant: string, id: string, payload: Record<string, unknown> = {}) =>
    apiRequest<Record<string, unknown>>(
      `/tenants/${encodeURIComponent(tenant)}/ops/work-orders/${encodeURIComponent(id)}/confirm`,
      { method: "POST", body: payload },
    ),
  completeWorkOrder: (
    tenant: string,
    id: string,
    payload: CompleteWorkOrderRequest | Record<string, unknown>,
  ) =>
    apiRequest<Record<string, unknown>>(
      `/tenants/${encodeURIComponent(tenant)}/ops/work-orders/${encodeURIComponent(id)}/complete`,
      { method: "POST", body: payload },
    ),
  rescheduleWorkOrder: (
    tenant: string,
    id: string,
    payload: RescheduleOrderRequest | Record<string, unknown>,
  ) =>
    apiRequest<Record<string, unknown>>(
      `/tenants/${encodeURIComponent(tenant)}/ops/work-orders/${encodeURIComponent(id)}/reschedule`,
      { method: "POST", body: payload },
    ),
  cancelWorkOrder: (
    tenant: string,
    id: string,
    payload: CancelOrderRequest | Record<string, unknown> = {},
  ) =>
    apiRequest<Record<string, unknown>>(
      `/tenants/${encodeURIComponent(tenant)}/ops/work-orders/${encodeURIComponent(id)}/cancel`,
      { method: "POST", body: payload },
    ),
  splitWorkOrder: (
    tenant: string,
    woId: string,
    payload: SplitWorkOrderRequest | Record<string, unknown>,
  ) =>
    apiRequest<SplitWorkOrderResponse>(
      `/tenants/${encodeURIComponent(tenant)}/ops/work-orders/${encodeURIComponent(woId)}/split`,
      { method: "POST", body: payload },
    ),
  releaseMtoWorkOrder: (
    tenant: string,
    soId: string,
    lineNo: number,
    payload: ReleaseMtoWorkOrderRequest | Record<string, unknown> = {},
  ) =>
    apiRequest<ReleaseMtoWorkOrderResponse>(
      `/tenants/${encodeURIComponent(tenant)}/ops/sales-orders/${encodeURIComponent(soId)}/lines/${encodeURIComponent(String(lineNo))}/release-mto-wo`,
      { method: "POST", body: payload },
    ),
  postLandedCost: (tenant: string, payload: LandedCostRequest | Record<string, unknown>) =>
    apiRequest<Record<string, unknown>>(
      `/tenants/${encodeURIComponent(tenant)}/procure/landed-cost`,
      { method: "POST", body: payload },
    ),
  issuePurchaseOrder: (
    tenant: string,
    poId: string,
    body: IssuePurchaseOrderRequest = {},
  ) =>
    apiRequest<IssuePurchaseOrderResponse>(
      `/tenants/${encodeURIComponent(tenant)}/procure/purchase-orders/${encodeURIComponent(poId)}/issue`,
      { method: "POST", body },
    ),
  expeditePurchaseOrder: (
    tenant: string,
    poId: string,
    body: ExpeditePurchaseOrderRequest,
  ) =>
    apiRequest<ExpeditePurchaseOrderResponse>(
      `/tenants/${encodeURIComponent(tenant)}/procure/purchase-orders/${encodeURIComponent(poId)}/expedite`,
      { method: "POST", body },
    ),
  patchPurchaseOrderLine: (
    tenant: string,
    poId: string,
    lineNo: number,
    payload: PatchPurchaseOrderLineRequest | Record<string, unknown>,
  ) =>
    apiRequest<PatchPurchaseOrderLineResponse>(
      `/tenants/${encodeURIComponent(tenant)}/procure/purchase-orders/${encodeURIComponent(poId)}/lines/${encodeURIComponent(String(lineNo))}`,
      { method: "PATCH", body: payload },
    ),
  receivePurchaseOrder: (
    tenant: string,
    id: string,
    payload: ReceivePurchaseOrderRequest | Record<string, unknown>,
  ) =>
    apiRequest<Record<string, unknown>>(
      `/tenants/${encodeURIComponent(tenant)}/procure/purchase-orders/${encodeURIComponent(id)}/receive`,
      { method: "POST", body: payload },
    ),
  reschedulePurchaseOrder: (
    tenant: string,
    id: string,
    payload: RescheduleOrderRequest | Record<string, unknown>,
  ) =>
    apiRequest<Record<string, unknown>>(
      `/tenants/${encodeURIComponent(tenant)}/procure/purchase-orders/${encodeURIComponent(id)}/reschedule`,
      { method: "POST", body: payload },
    ),
  cancelPurchaseOrder: (
    tenant: string,
    id: string,
    payload: CancelOrderRequest | Record<string, unknown> = {},
  ) =>
    apiRequest<Record<string, unknown>>(
      `/tenants/${encodeURIComponent(tenant)}/procure/purchase-orders/${encodeURIComponent(id)}/cancel`,
      { method: "POST", body: payload },
    ),
  convertRequisitionToPo: (
    tenant: string,
    payload: ConvertRequisitionToPoRequest | Record<string, unknown>,
  ) =>
    apiRequest<Record<string, unknown>>(
      `/tenants/${encodeURIComponent(tenant)}/procure/requisitions/convert-to-po`,
      { method: "POST", body: payload },
    ),
  convertSingleRequisitionToPo: (
    tenant: string,
    reqId: string,
    payload: ConvertSingleRequisitionToPoRequest | Record<string, unknown> = {},
  ) =>
    apiRequest<Record<string, unknown>>(
      `/tenants/${encodeURIComponent(tenant)}/procure/requisitions/${encodeURIComponent(reqId)}/convert-to-po`,
      { method: "POST", body: payload },
    ),
  holdSalesOrder: (tenant: string, body: SalesOrderRecord) =>
    apiRequest<SalesOrderRecord>(
      `/tenants/${encodeURIComponent(tenant)}/sales/orders/${encodeURIComponent(body.id)}/hold`,
      { method: "POST", body },
    ),
  pickupSalesOrder: (tenant: string, id: string, body: PickupRequest) =>
    apiRequest<Receipt>(
      `/tenants/${encodeURIComponent(tenant)}/sales/orders/${encodeURIComponent(id)}/pickup`,
      { method: "POST", body },
    ),
  shipSalesOrder: (
    tenant: string,
    id: string,
    payload: ShipSalesOrderRequest | Record<string, unknown>,
  ) =>
    apiRequest<Record<string, unknown>>(
      `/tenants/${encodeURIComponent(tenant)}/sales/orders/${encodeURIComponent(id)}/ship`,
      { method: "POST", body: payload },
    ),
  rescheduleSalesOrder: (
    tenant: string,
    id: string,
    payload: RescheduleOrderRequest | Record<string, unknown>,
  ) =>
    apiRequest<Record<string, unknown>>(
      `/tenants/${encodeURIComponent(tenant)}/sales/orders/${encodeURIComponent(id)}/reschedule`,
      { method: "POST", body: payload },
    ),
  cancelSalesOrder: (
    tenant: string,
    id: string,
    payload: CancelOrderRequest | Record<string, unknown> = {},
  ) =>
    apiRequest<Record<string, unknown>>(
      `/tenants/${encodeURIComponent(tenant)}/sales/orders/${encodeURIComponent(id)}/cancel`,
      { method: "POST", body: payload },
    ),
  getSalesOrderDiagnostics: (tenant: string, orderId: string, company?: string) =>
    apiRequest<SalesOrderDiagnosticsResponse>(
      `/tenants/${encodeURIComponent(tenant)}/sales/orders/${encodeURIComponent(orderId)}/diagnostics`,
      { query: company ? { company } : undefined },
    ),
  getSalesOrdersReadinessSummary: (tenant: string, company?: string) =>
    apiRequest<SalesOrdersReadinessSummaryResponse>(
      `/tenants/${encodeURIComponent(tenant)}/sales/orders/readiness-summary`,
      { query: company ? { company } : undefined },
    ),
  updateSalesOrderBlocks: (
    tenant: string,
    orderId: string,
    body: UpdateSalesOrderBlocksRequest,
  ) =>
    apiRequest<UpdateSalesOrderBlocksResponse>(
      `/tenants/${encodeURIComponent(tenant)}/sales/orders/${encodeURIComponent(orderId)}/blocks`,
      { method: "POST", body },
    ),
  requestSalesOrderPricingApproval: (
    tenant: string,
    soId: string,
    payload: RequestSalesOrderPricingApprovalRequest | Record<string, unknown> = {},
  ) =>
    apiRequest<RequestSalesOrderPricingApprovalResponse>(
      `/tenants/${encodeURIComponent(tenant)}/sales/orders/${encodeURIComponent(soId)}/request-pricing-approval`,
      { method: "POST", body: payload },
    ),
  addSalesOrderNote: (tenant: string, orderId: string, body: AddSalesOrderNoteRequest) =>
    apiRequest<SalesOrderNoteMutationResponse>(
      `/tenants/${encodeURIComponent(tenant)}/sales/orders/${encodeURIComponent(orderId)}/notes`,
      { method: "POST", body },
    ),
  patchSalesOrderNote: (
    tenant: string,
    orderId: string,
    noteId: string,
    body: PatchSalesOrderNoteRequest,
  ) =>
    apiRequest<SalesOrderNoteMutationResponse>(
      `/tenants/${encodeURIComponent(tenant)}/sales/orders/${encodeURIComponent(orderId)}/notes/${encodeURIComponent(noteId)}`,
      { method: "PATCH", body },
    ),
  resolveSalesOrderNote: (
    tenant: string,
    orderId: string,
    noteId: string,
    body?: ResolveSalesOrderNoteRequest,
  ) =>
    apiRequest<SalesOrderNoteMutationResponse>(
      `/tenants/${encodeURIComponent(tenant)}/sales/orders/${encodeURIComponent(orderId)}/notes/${encodeURIComponent(noteId)}/resolve`,
      { method: "POST", body: body ?? {} },
    ),
  getSalesEscalations: (tenant: string, params?: SalesEscalationsQuery) =>
    apiRequest<SalesEscalationsResponse>(
      `/tenants/${encodeURIComponent(tenant)}/sales/escalations`,
      { query: params as Record<string, string | number | boolean | undefined | null> | undefined },
    ),
  getCustomer360: (tenant: string, customerId: string, company?: string) =>
    apiRequest<Customer360Response>(
      `/tenants/${encodeURIComponent(tenant)}/sales/customers/${encodeURIComponent(customerId)}/360`,
      { query: company ? { company } : undefined },
    ),
  evaluateSalesAtp: (tenant: string, body: SalesAtpRequest) =>
    apiRequest<SalesAtpResponse>(
      `/tenants/${encodeURIComponent(tenant)}/sales/atp`,
      { method: "POST", body: withLocalDay(body) },
    ),
  stageRescueStoProposal: (tenant: string, body: StageRescueStoRequest) =>
    apiRequest<StageRescueStoResponse>(
      `/tenants/${encodeURIComponent(tenant)}/sales/atp/stage-rescue-sto`,
      { method: "POST", body: withLocalDay(body) },
    ),
  listSalesPriceLists: (tenant: string, company?: string) =>
    apiRequest<SalesPriceListsResponse>(
      `/tenants/${encodeURIComponent(tenant)}/sales/price-lists`,
      { query: company ? { company } : undefined },
    ),
  upsertSalesPriceList: (tenant: string, body: UpsertSalesPriceListRequest) =>
    apiRequest<UpsertSalesPriceListResponse>(
      `/tenants/${encodeURIComponent(tenant)}/sales/price-lists`,
      { method: "POST", body },
    ),
  lookupSalesPrice: (tenant: string, body: SalesPriceLookupRequest) =>
    apiRequest<SalesPriceLookupResponse>(
      `/tenants/${encodeURIComponent(tenant)}/sales/price-lookup`,
      { method: "POST", body },
    ),
  getConfiguratorFamilies: (tenant: string, company?: string) =>
    apiRequest<ConfiguratorFamiliesResponse>(
      `/tenants/${encodeURIComponent(tenant)}/configurator/families`,
      { query: company ? { company } : undefined },
    ),
  configureVariant: (tenant: string, body: ConfigureVariantRequest) =>
    apiRequest<ConfigureVariantResponse>(
      `/tenants/${encodeURIComponent(tenant)}/configurator/configure`,
      { method: "POST", body },
    ),
  getConfiguratorDomains: (tenant: string, body: ConfiguratorDomainsRequest) =>
    apiRequest<ConfiguratorDomainsResponse>(
      `/tenants/${encodeURIComponent(tenant)}/configurator/domains`,
      { method: "POST", body },
    ),
  listCustomConfiguratorFamilies: (tenant: string, company?: string) =>
    apiRequest<CustomConfiguratorFamiliesResponse>(
      `/tenants/${encodeURIComponent(tenant)}/configurator/custom-families`,
      { query: company ? { company } : undefined },
    ),
  upsertCustomConfiguratorFamily: (
    tenant: string,
    body: CustomConfiguratorFamilyDto | Record<string, unknown>,
  ) =>
    apiRequest<UpsertCustomConfiguratorFamilyResponse>(
      `/tenants/${encodeURIComponent(tenant)}/configurator/custom-families`,
      { method: "POST", body },
    ),
  postQuoteMatrix: (tenant: string, payload: Record<string, unknown>) =>
    apiRequest<Record<string, unknown>>(
      `/tenants/${encodeURIComponent(tenant)}/sales/quote-matrix`,
      { method: "POST", body: payload },
    ),
  listSalesQuotes: (tenant: string, query?: { company?: string; customer_id?: string }) =>
    apiRequest<{ quotes: Array<Record<string, unknown>> }>(
      `/tenants/${encodeURIComponent(tenant)}/sales/quotes`,
      { query: withLocalDay(query) },
    ),
  createSalesQuote: (tenant: string, payload: CreateSalesQuoteRequest | Record<string, unknown>) =>
    apiRequest<Record<string, unknown>>(`/tenants/${encodeURIComponent(tenant)}/sales/quotes`, {
      method: "POST",
      body: withLocalDay(payload),
    }),
  awardSalesQuote: (
    tenant: string,
    id: string,
    payload: AwardSalesQuoteRequest | Record<string, unknown>,
  ) =>
    apiRequest<Record<string, unknown>>(
      `/tenants/${encodeURIComponent(tenant)}/sales/quotes/${encodeURIComponent(id)}/award`,
      { method: "POST", body: withLocalDay(payload) },
    ),
  convertBooksEstimateToSalesOrder: (
    tenant: string,
    estimateId: string,
    payload: {
      company?: string;
      plant?: string;
      customer_id?: string;
      customer_name?: string;
      currency?: string;
      requested_ship_date?: string;
      customer_po?: string;
      lines: Array<{
        item_id?: string;
        description: string;
        qty: string | number;
        unit_price: string | number;
      }>;
    },
  ) =>
    apiRequest<{
      sales_order: SalesOrderRecord;
      sales_order_record?: SalesOrderRecord;
      service_item_id?: string | null;
      estimate_id?: string;
    }>(
      `/tenants/${encodeURIComponent(tenant)}/ops/estimates/${encodeURIComponent(estimateId)}/convert-to-sales-order`,
      { method: "POST", body: withLocalDay(payload) },
    ),
  downloadSalesQuotePdf: (tenant: string, id: string, query?: { company?: string }) =>
    apiDownloadBinary(
      `/tenants/${encodeURIComponent(tenant)}/sales/quotes/${encodeURIComponent(id)}/pdf`,
      { method: "GET", query: withLocalDay(query), accept: "application/pdf" },
    ),

  // Quality CRUD (Gauges, Inspection Plans, Physical Inspections, NCRs, CAPAs)
  listQualityGauges: (tenant: string, query?: { company?: string }) =>
    apiRequest<{ gauges: QualityGaugeDto[] }>(
      `/tenants/${encodeURIComponent(tenant)}/quality/gauges`,
      { query },
    ),
  createQualityGauge: (tenant: string, payload: CreateQualityGaugeRequest) =>
    apiRequest<{ gauge: QualityGaugeDto }>(
      `/tenants/${encodeURIComponent(tenant)}/quality/gauges`,
      { method: "POST", body: payload },
    ),
  updateQualityGauge: (
    tenant: string,
    id: string,
    payload: Partial<CreateQualityGaugeRequest>,
  ) =>
    apiRequest<{ gauge: QualityGaugeDto }>(
      `/tenants/${encodeURIComponent(tenant)}/quality/gauges/${encodeURIComponent(id)}`,
      { method: "PUT", body: payload },
    ),
  listQualityPlans: (tenant: string, query?: { company?: string; part_id?: string }) =>
    apiRequest<{ plans: QualityPlanDto[] }>(
      `/tenants/${encodeURIComponent(tenant)}/quality/plans`,
      { query },
    ),
  createQualityPlan: (tenant: string, payload: CreateQualityPlanRequest) =>
    apiRequest<{ plan: QualityPlanDto }>(
      `/tenants/${encodeURIComponent(tenant)}/quality/plans`,
      { method: "POST", body: payload },
    ),
  listQualityInspections: (tenant: string, query?: { company?: string; work_order_id?: string }) =>
    apiRequest<{ inspections: QualityInspectionDto[]; certificates: Record<string, QualityCertificateDto> }>(
      `/tenants/${encodeURIComponent(tenant)}/quality/inspections`,
      { query },
    ),
  createQualityInspection: (tenant: string, payload: CreateQualityInspectionRequest) =>
    apiRequest<{ inspection: QualityInspectionDto }>(
      `/tenants/${encodeURIComponent(tenant)}/quality/inspections`,
      { method: "POST", body: payload },
    ),
  listQualityNcrs: (tenant: string, query?: { company?: string; work_order_id?: string }) =>
    apiRequest<{ ncrs: QualityNcrDto[] }>(
      `/tenants/${encodeURIComponent(tenant)}/quality/ncrs`,
      { query },
    ),
  createQualityNcr: (tenant: string, payload: CreateQualityNcrRequest) =>
    apiRequest<{ ncr: QualityNcrDto }>(`/tenants/${encodeURIComponent(tenant)}/quality/ncrs`, {
      method: "POST",
      body: payload,
    }),
  dispositionNcr: (tenant: string, ncrId: string, body: DispositionNcrRequest) =>
    apiRequest<DispositionNcrResponse>(
      `/tenants/${encodeURIComponent(tenant)}/quality/ncrs/${encodeURIComponent(ncrId)}/disposition`,
      { method: "POST", body },
    ),
  spawnEcoFromNcr: (
    tenant: string,
    ncrId: string,
    body: SpawnQualityEcoRequest = {},
  ) =>
    apiRequest<SpawnNcrEcoResponse>(
      `/tenants/${encodeURIComponent(tenant)}/quality/ncrs/${encodeURIComponent(ncrId)}/spawn-eco`,
      { method: "POST", body },
    ),
  listQualityCapas: (
    tenant: string,
    queryOrCompany?: string | { company?: string; ncr_id?: string },
  ) =>
    apiRequest<{ capas: QualityCapaDto[] }>(
      `/tenants/${encodeURIComponent(tenant)}/quality/capas`,
      {
        query:
          typeof queryOrCompany === "string"
            ? { company: queryOrCompany }
            : queryOrCompany,
      },
    ),
  createQualityCapa: (tenant: string, payload: CreateQualityCapaRequest) =>
    apiRequest<{ capa: QualityCapaDto }>(`/tenants/${encodeURIComponent(tenant)}/quality/capas`, {
      method: "POST",
      body: payload,
    }),
  completeCapaAction: (
    tenant: string,
    capaId: string,
    actionId: string,
    body: CompleteCapaActionRequest = {},
  ) =>
    apiRequest<{ capa: QualityCapaDto }>(
      `/tenants/${encodeURIComponent(tenant)}/quality/capas/${encodeURIComponent(capaId)}/actions/${encodeURIComponent(actionId)}/complete`,
      { method: "POST", body },
    ),
  verifyCloseCapa: (
    tenant: string,
    capaId: string,
    body: VerifyCloseCapaRequest = {},
  ) =>
    apiRequest<VerifyCloseCapaResponse>(
      `/tenants/${encodeURIComponent(tenant)}/quality/capas/${encodeURIComponent(capaId)}/verify-close`,
      { method: "POST", body },
    ),
  spawnEcoFromCapa: (
    tenant: string,
    capaId: string,
    body: SpawnQualityEcoRequest = {},
  ) =>
    apiRequest<SpawnCapaEcoResponse>(
      `/tenants/${encodeURIComponent(tenant)}/quality/capas/${encodeURIComponent(capaId)}/spawn-eco`,
      { method: "POST", body },
    ),

  // Printed documents, each from the record it prints
  /** A written check as it prints, on blank stock with form guides or on preprinted stock. */
  downloadCheckPdf: (
    tenant: string,
    checkId: string,
    print: { company?: string; stock: "blank" | "preprinted"; offset_x_mm?: number; offset_y_mm?: number },
  ) =>
    apiDownloadBinary(
      `/tenants/${encodeURIComponent(tenant)}/books/checks/${encodeURIComponent(checkId)}/pdf`,
      {
        method: "GET",
        query: {
          company: print.company,
          stock: print.stock,
          offset_x_mm: print.offset_x_mm,
          offset_y_mm: print.offset_y_mm,
        },
        accept: "application/pdf",
      },
    ),
  /** An estimate as the customer receives it, from its record in Books. */
  downloadBooksEstimatePdf: (tenant: string, estimateId: string, query?: { company?: string }) =>
    apiDownloadBinary(
      `/tenants/${encodeURIComponent(tenant)}/books/estimates/${encodeURIComponent(estimateId)}/pdf`,
      { method: "GET", query, accept: "application/pdf" },
    ),
  /** A VOID specimen to hold over check stock and set the printer's offsets. */
  downloadCheckAlignmentTestPdf: (
    tenant: string,
    body: { company?: string; preprinted_stock: boolean; offset_x_mm: number; offset_y_mm: number },
  ) =>
    apiDownloadBinary(`/tenants/${encodeURIComponent(tenant)}/docs/checks/alignment-test`, {
      method: "POST",
      body,
      accept: "application/pdf",
    }),
  downloadTravelerPdf: (tenant: string, payload: Record<string, unknown>) =>
    apiDownloadBinary(`/tenants/${encodeURIComponent(tenant)}/docs/traveler`, {
      method: "POST",
      body: payload,
      accept: "application/pdf",
    }),
  downloadPurchaseOrderPdf: (
    tenant: string,
    body: PurchaseOrderPdfRequest | Record<string, unknown>,
  ) =>
    apiDownloadBinary(`/tenants/${encodeURIComponent(tenant)}/docs/purchase-order`, {
      method: "POST",
      body,
      accept: "application/pdf",
    }),
  downloadBankReconciliationPdf: (
    tenant: string,
    payload: BankReconciliationPdfRequest | Record<string, unknown>,
  ) =>
    apiDownloadBinary(`/tenants/${encodeURIComponent(tenant)}/docs/bank-reconciliation`, {
      method: "POST",
      body: payload,
      accept: "application/pdf",
    }),
  downloadWorkOrderFaiPdf: (tenant: string, workOrderId: string, query?: { company?: string }) =>
    apiDownloadBinary(
      `/tenants/${encodeURIComponent(tenant)}/ops/work-orders/${encodeURIComponent(workOrderId)}/fai.pdf`,
      { method: "GET", query, accept: "application/pdf" },
    ),
  downloadWorkOrderCocPdf: (tenant: string, workOrderId: string, query?: { company?: string }) =>
    apiDownloadBinary(
      `/tenants/${encodeURIComponent(tenant)}/ops/work-orders/${encodeURIComponent(workOrderId)}/coc.pdf`,
      { method: "GET", query, accept: "application/pdf" },
    ),
  downloadWorkOrderCertPacketPdf: (
    tenant: string,
    workOrderId: string,
    query?: { company?: string },
  ) =>
    apiDownloadBinary(
      `/tenants/${encodeURIComponent(tenant)}/ops/work-orders/${encodeURIComponent(workOrderId)}/cert-packet.pdf`,
      { method: "GET", query, accept: "application/pdf" },
    ),
  downloadWorkOrderPickListPdf: (
    tenant: string,
    woId: string,
    query?: { company?: string },
  ) =>
    apiDownloadBinary(
      `/tenants/${encodeURIComponent(tenant)}/ops/work-orders/${encodeURIComponent(woId)}/pick-list.pdf`,
      { method: "GET", query, accept: "application/pdf" },
    ),

  // Tenant SHA-256 File Vault & PDM Lifecycle / Drawing Balloons
  uploadTenantFile: (tenant: string, payload: UploadTenantFileRequest) =>
    apiRequest<TenantFileMeta>(`/tenants/${encodeURIComponent(tenant)}/files`, {
      method: "POST",
      body: payload,
    }),
  uploadFile: (tenant: string, payload: UploadTenantFileRequest) =>
    apiRequest<TenantFileMeta>(`/tenants/${encodeURIComponent(tenant)}/files`, {
      method: "POST",
      body: payload,
    }),
  listTenantFiles: (
    tenant: string,
    query?: {
      company?: string;
      linked_entity_id?: string;
      linked_entity_kind?: string;
      pdm_state?: string;
      doc_number?: string;
    },
  ) =>
    apiRequest<TenantFilesListResponse>(`/tenants/${encodeURIComponent(tenant)}/files`, { query }),
  getTenantFileUrl: (tenant: string, fileId: string): string =>
    `${getApiBaseUrl()}/tenants/${encodeURIComponent(tenant)}/files/${encodeURIComponent(fileId)}`,
  checkoutFile: (tenant: string, fileId: string, body: { company?: string } = {}) =>
    apiRequest<FilePdmMutationResponse>(
      `/tenants/${encodeURIComponent(tenant)}/files/${encodeURIComponent(fileId)}/checkout`,
      { method: "POST", body },
    ),
  checkinFile: (tenant: string, fileId: string, body: FileCheckinRequest = {}) =>
    apiRequest<FilePdmMutationResponse>(
      `/tenants/${encodeURIComponent(tenant)}/files/${encodeURIComponent(fileId)}/checkin`,
      { method: "POST", body },
    ),
  transitionFilePdm: (tenant: string, fileId: string, body: TransitionFilePdmRequest) =>
    apiRequest<TransitionFilePdmResponse>(
      `/tenants/${encodeURIComponent(tenant)}/files/${encodeURIComponent(fileId)}/transition`,
      { method: "POST", body },
    ),
  reviseTenantFile: (
    tenant: string,
    fileId: string,
    payload: ReviseTenantFileRequest | Record<string, unknown> = {},
  ) =>
    apiRequest<ReviseTenantFileResponse>(
      `/tenants/${encodeURIComponent(tenant)}/files/${encodeURIComponent(fileId)}/revise`,
      { method: "POST", body: payload },
    ),
  getFileHistory: (tenant: string, fileId: string, company?: string) =>
    apiRequest<FileHistoryResponse>(
      `/tenants/${encodeURIComponent(tenant)}/files/${encodeURIComponent(fileId)}/history`,
      { query: company ? { company } : undefined },
    ),
  listDrawingBalloons: (tenant: string, fileId: string, company?: string) =>
    apiRequest<DrawingBalloonsListResponse>(
      `/tenants/${encodeURIComponent(tenant)}/files/${encodeURIComponent(fileId)}/balloons`,
      { query: company ? { company } : undefined },
    ),
  upsertDrawingBalloon: (tenant: string, fileId: string, body: UpsertDrawingBalloonRequest) =>
    apiRequest<{ balloon: DrawingBalloonDto }>(
      `/tenants/${encodeURIComponent(tenant)}/files/${encodeURIComponent(fileId)}/balloons`,
      { method: "POST", body },
    ),
  deleteDrawingBalloon: (tenant: string, fileId: string, balloonId: string, company?: string) =>
    apiRequest<{ deleted: boolean; file_id: string; balloon_id: string }>(
      `/tenants/${encodeURIComponent(tenant)}/files/${encodeURIComponent(fileId)}/balloons/${encodeURIComponent(balloonId)}`,
      { method: "DELETE", query: company ? { company } : undefined },
    ),

  // CAD Bridge, 3D Models, Fit/Clash/Print, CNC/NC Analysis, ECM Workflows/ECOs & ETO Projects
  getCadModelUrl: (tenant: string, fileId: string): string =>
    `${getApiBaseUrl()}/tenants/${encodeURIComponent(tenant)}/cad/models/${encodeURIComponent(fileId)}`,
  cadSync: (tenant: string, payload: { project_root: string; company?: string; plant?: string }) =>
    apiRequest<Record<string, unknown>>(`/tenants/${encodeURIComponent(tenant)}/cad/sync`, {
      method: "POST",
      body: payload,
    }),
  postCadFit: (tenant: string, payload: CadFitRequest | Record<string, unknown>) =>
    apiRequest<Record<string, unknown>>(`/tenants/${encodeURIComponent(tenant)}/cad/fit`, {
      method: "POST",
      body: payload,
    }),
  runCadClashScan: (tenant: string, body: CadClashScanRequest) =>
    apiRequest<CadClashScanResponse>(`/tenants/${encodeURIComponent(tenant)}/cad/clash-scan`, {
      method: "POST",
      body,
    }),
  listCadFitRules: (
    tenant: string,
    partIdOrParams?: string | { part_id?: string; company?: string },
  ) =>
    apiRequest<{ company: string; rules: CadFitRuleDto[] }>(
      `/tenants/${encodeURIComponent(tenant)}/cad/fit-rules`,
      {
        query:
          typeof partIdOrParams === "string"
            ? { part_id: partIdOrParams }
            : partIdOrParams,
      },
    ),
  upsertCadFitRule: (tenant: string, body: UpsertCadFitRuleRequest) =>
    apiRequest<{ rule: CadFitRuleDto }>(`/tenants/${encodeURIComponent(tenant)}/cad/fit-rules`, {
      method: "POST",
      body,
    }),
  deleteCadFitRule: (tenant: string, ruleId: string, company?: string) =>
    apiRequest<{ deleted: boolean; rule_id: string }>(
      `/tenants/${encodeURIComponent(tenant)}/cad/fit-rules/${encodeURIComponent(ruleId)}`,
      { method: "DELETE", query: company ? { company } : undefined },
    ),
  runCadFitRules: (tenant: string, body: RunCadFitRulesRequest) =>
    apiRequest<RunCadFitRulesResponse>(`/tenants/${encodeURIComponent(tenant)}/cad/fit-rules/run`, {
      method: "POST",
      body,
    }),
  listCadFitRuns: (
    tenant: string,
    params?: { part_id?: string; file_id?: string; company?: string },
  ) =>
    apiRequest<CadFitRunsListResponse>(`/tenants/${encodeURIComponent(tenant)}/cad/fit-runs`, {
      query: params,
    }),
  postCadPrint: (tenant: string, payload: CadPrintRequest | Record<string, unknown>) =>
    apiRequest<Record<string, unknown>>(`/tenants/${encodeURIComponent(tenant)}/cad/print`, {
      method: "POST",
      body: payload,
    }),
  cadCncAnalyze: (tenant: string, payload: Record<string, unknown>) =>
    apiRequest<Record<string, unknown>>(`/tenants/${encodeURIComponent(tenant)}/cad/cnc-analyze`, {
      method: "POST",
      body: payload,
    }),
  cadNcAnalyze: (tenant: string, payload: Record<string, unknown>) =>
    apiRequest<Record<string, unknown>>(`/tenants/${encodeURIComponent(tenant)}/cad/nc-analyze`, {
      method: "POST",
      body: payload,
    }),
  cadCompareEco: (tenant: string, payload: Record<string, unknown>) =>
    apiRequest<Record<string, unknown>>(`/tenants/${encodeURIComponent(tenant)}/cad/compare-eco`, {
      method: "POST",
      body: payload,
    }),
  listEcoWorkflows: (tenant: string, params?: { company?: string; lane?: string }) =>
    apiRequest<{ company: string; workflows: EcoWorkflowDto[] }>(
      `/tenants/${encodeURIComponent(tenant)}/ecm/workflows`,
      { query: params },
    ),
  createEcoWorkflow: (tenant: string, body: UpsertEcoWorkflowRequest) =>
    apiRequest<{ workflow: EcoWorkflowDto }>(
      `/tenants/${encodeURIComponent(tenant)}/ecm/workflows`,
      { method: "POST", body },
    ),
  updateEcoWorkflow: (tenant: string, workflowId: string, body: UpsertEcoWorkflowRequest) =>
    apiRequest<{ workflow: EcoWorkflowDto }>(
      `/tenants/${encodeURIComponent(tenant)}/ecm/workflows/${encodeURIComponent(workflowId)}`,
      { method: "PUT", body },
    ),
  deleteEcoWorkflow: (tenant: string, workflowId: string, company?: string) =>
    apiRequest<{ deleted: boolean; workflow_id: string }>(
      `/tenants/${encodeURIComponent(tenant)}/ecm/workflows/${encodeURIComponent(workflowId)}`,
      { method: "DELETE", query: company ? { company } : undefined },
    ),
  listEcos: (tenant: string, query?: { company?: string; status?: string; lane?: string }) =>
    apiRequest<{ ecos: EcoRecordDto[] }>(`/tenants/${encodeURIComponent(tenant)}/ecm/ecos`, {
      query,
    }),
  createEco: (tenant: string, payload: CreateEcoRequest) =>
    apiRequest<{ eco: EcoRecordDto }>(`/tenants/${encodeURIComponent(tenant)}/ecm/ecos`, {
      method: "POST",
      body: payload,
    }),
  createSpecialOrderEcoRequest: (tenant: string, payload: CreateSpecialOrderEcoRequest) =>
    apiRequest<{ eco: EcoRecordDto; [key: string]: unknown }>(
      `/tenants/${encodeURIComponent(tenant)}/ecm/special-order-requests`,
      {
        method: "POST",
        body: payload,
      },
    ),
  getEcoDetail: (tenant: string, ecoId: string, company?: string) =>
    apiRequest<EcoDetailResponse>(
      `/tenants/${encodeURIComponent(tenant)}/ecm/ecos/${encodeURIComponent(ecoId)}/detail`,
      { query: company ? { company } : undefined },
    ),
  linkEcoQualityRecord: (
    tenant: string,
    ecoId: string,
    body: { company: string } & ({ ncr_id: string } | { capa_id: string }),
  ) =>
    apiRequest<{ eco_id: string; record_id: string }>(
      `/tenants/${encodeURIComponent(tenant)}/ecm/ecos/${encodeURIComponent(ecoId)}/link-quality`,
      { method: "POST", body },
    ),
  patchEco: (tenant: string, ecoId: string, body: PatchEcoRequest) =>
    apiRequest<{ eco: EcoRecordDto }>(
      `/tenants/${encodeURIComponent(tenant)}/ecm/ecos/${encodeURIComponent(ecoId)}`,
      { method: "PATCH", body },
    ),
  submitEco: (tenant: string, ecoId: string, body: SubmitEcoRequest = {}) =>
    apiRequest<SubmitEcoResponse>(
      `/tenants/${encodeURIComponent(tenant)}/ecm/ecos/${encodeURIComponent(ecoId)}/submit`,
      { method: "POST", body },
    ),
  approveEco: (tenant: string, ecoId: string, payload: ApproveEcoRequest = {}) =>
    apiRequest<{ eco: EcoRecordDto; single_owner_override?: boolean }>(
      `/tenants/${encodeURIComponent(tenant)}/ecm/ecos/${encodeURIComponent(ecoId)}/approve`,
      { method: "POST", body: payload },
    ),
  rejectEco: (tenant: string, ecoId: string, body: RejectEcoRequest) =>
    apiRequest<{ eco: EcoRecordDto }>(
      `/tenants/${encodeURIComponent(tenant)}/ecm/ecos/${encodeURIComponent(ecoId)}/reject`,
      { method: "POST", body },
    ),
  requestEcoChanges: (tenant: string, ecoId: string, body: RequestEcoChangesRequest) =>
    apiRequest<{ eco: EcoRecordDto }>(
      `/tenants/${encodeURIComponent(tenant)}/ecm/ecos/${encodeURIComponent(ecoId)}/request-changes`,
      { method: "POST", body },
    ),
  signoffEco: (tenant: string, ecoId: string, body: SignoffEcoRequest) =>
    apiRequest<SignoffEcoResponse>(
      `/tenants/${encodeURIComponent(tenant)}/ecm/ecos/${encodeURIComponent(ecoId)}/signoff`,
      { method: "POST", body },
    ),
  updateEcoChecklistItem: (
    tenant: string,
    ecoId: string,
    itemId: string,
    body: UpdateEcoChecklistItemRequest,
  ) =>
    apiRequest<UpdateEcoChecklistItemResponse>(
      `/tenants/${encodeURIComponent(tenant)}/ecm/ecos/${encodeURIComponent(ecoId)}/checklist/${encodeURIComponent(itemId)}`,
      { method: "PATCH", body },
    ),
  listEcoComments: (tenant: string, ecoId: string, company?: string) =>
    apiRequest<{ company: string; eco_id: string; comments: EcoCommentDto[] }>(
      `/tenants/${encodeURIComponent(tenant)}/ecm/ecos/${encodeURIComponent(ecoId)}/comments`,
      { query: company ? { company } : undefined },
    ),
  postEcoComment: (tenant: string, ecoId: string, body: PostEcoCommentRequest) =>
    apiRequest<{ comment: EcoCommentDto }>(
      `/tenants/${encodeURIComponent(tenant)}/ecm/ecos/${encodeURIComponent(ecoId)}/comments`,
      { method: "POST", body },
    ),
  pushEcoToWorkOrders: (tenant: string, ecoId: string, body: PushEcoToWorkOrdersRequest) =>
    apiRequest<PushEcoToWorkOrdersResponse>(
      `/tenants/${encodeURIComponent(tenant)}/ecm/ecos/${encodeURIComponent(ecoId)}/push-work-orders`,
      { method: "POST", body },
    ),
  implementEco: (tenant: string, ecoId: string, payload: ImplementEcoRequest = {}) =>
    apiRequest<ImplementEcoResponse>(
      `/tenants/${encodeURIComponent(tenant)}/ecm/ecos/${encodeURIComponent(ecoId)}/implement`,
      { method: "POST", body: payload },
    ),
  listEtoProjects: (tenant: string, company?: string) =>
    apiRequest<EtoProjectsListResponse>(
      `/tenants/${encodeURIComponent(tenant)}/eto/projects`,
      { query: company ? { company } : undefined },
    ),
  createEtoProject: (tenant: string, body: CreateEtoProjectRequest) =>
    apiRequest<{ project: EtoProjectDto }>(
      `/tenants/${encodeURIComponent(tenant)}/eto/projects`,
      { method: "POST", body },
    ),
  updateEtoProjectPhase: (
    tenant: string,
    projectId: string,
    body: UpdateEtoProjectPhaseRequest,
  ) =>
    apiRequest<EtoPhaseTransitionResponse>(
      `/tenants/${encodeURIComponent(tenant)}/eto/projects/${encodeURIComponent(projectId)}/phase`,
      { method: "POST", body },
    ),

  // Approval requests, analyzers that add to them, external integrations and migrations
  listProposals: (tenant: string, query?: { area?: string; status?: string; company?: string }) =>
    apiRequest<{
      count?: number;
      summary?: Record<string, unknown>;
      proposals: Array<Record<string, unknown>>;
    }>(`/tenants/${encodeURIComponent(tenant)}/proposals`, { query }),
  batchApproveProposals: (
    tenant: string,
    payload: {
      proposal_ids: string[];
      note?: string;
    },
  ) =>
    apiRequest<{ approved_count: number; proposals: Array<Record<string, unknown>> }>(
      `/tenants/${encodeURIComponent(tenant)}/proposals/batch-approve`,
      { method: "POST", body: payload },
    ),
  batchApproveAndExecuteProposals: (tenant: string, payload: BatchApproveAndExecuteRequest) =>
    apiRequest<Record<string, unknown>>(
      `/tenants/${encodeURIComponent(tenant)}/proposals/batch-approve-and-execute`,
      { method: "POST", body: payload },
    ),
  approveProposal: (tenant: string, proposalId: string, note?: string) =>
    apiRequest<{ proposal: Record<string, unknown> }>(
      `/tenants/${encodeURIComponent(tenant)}/proposals/${encodeURIComponent(proposalId)}/approve`,
      { method: "POST", body: note ? { note } : {} },
    ),
  rejectProposal: (tenant: string, proposalId: string, reason: string) =>
    apiRequest<{ proposal: Record<string, unknown> }>(
      `/tenants/${encodeURIComponent(tenant)}/proposals/${encodeURIComponent(proposalId)}/reject`,
      { method: "POST", body: { reason } },
    ),
  executeProposal: (tenant: string, proposalId: string) =>
    apiRequest<{ proposal: Record<string, unknown> }>(
      `/tenants/${encodeURIComponent(tenant)}/proposals/${encodeURIComponent(proposalId)}/execute`,
      { method: "POST" },
    ),
  runShortageAnalyzer: (
    tenant: string,
    payload: ShortageAnalyzerRequest | Record<string, unknown> = {},
  ) =>
    apiRequest<Record<string, unknown>>(
      `/tenants/${encodeURIComponent(tenant)}/analyzers/shortage`,
      { method: "POST", body: payload },
    ),
  runInvoiceMatchAnalyzer: (
    tenant: string,
    payload: InvoiceMatchAnalyzerRequest | Record<string, unknown>,
  ) =>
    apiRequest<Record<string, unknown>>(
      `/tenants/${encodeURIComponent(tenant)}/analyzers/invoice-match`,
      { method: "POST", body: payload },
    ),
  runSapAuditAnalyzer: (
    tenant: string,
    payload: SapAuditAnalyzerRequest | Record<string, unknown> = {},
  ) =>
    apiRequest<Record<string, unknown>>(
      `/tenants/${encodeURIComponent(tenant)}/analyzers/sap-audit`,
      { method: "POST", body: payload },
    ),

  // External Integrations, Credentials Vault & Nexus Summary
  getIntegrationsStatus: (tenant: string, query?: { company?: string }) =>
    apiRequest<IntegrationsStatusResponse>(
      `/tenants/${encodeURIComponent(tenant)}/integrations/status`,
      { query },
    ),
  listIntegrationCredentials: (tenant: string) =>
    apiRequest<{ credentials: IntegrationCredentialSummary[] }>(
      `/tenants/${encodeURIComponent(tenant)}/integrations/credentials`,
    ),
  upsertIntegrationCredential: (
    tenant: string,
    provider: string,
    payload: UpsertIntegrationCredentialRequest,
  ) =>
    apiRequest<IntegrationCredentialSummary>(
      `/tenants/${encodeURIComponent(tenant)}/integrations/credentials/${encodeURIComponent(provider)}`,
      { method: "PUT", body: payload },
    ),
  deleteIntegrationCredential: (tenant: string, provider: string) =>
    apiRequest<{ deleted: boolean }>(
      `/tenants/${encodeURIComponent(tenant)}/integrations/credentials/${encodeURIComponent(provider)}`,
      { method: "DELETE" },
    ),
  triggerIntegrationSync: (
    tenant: string,
    provider: string,
    payload: TriggerIntegrationSyncRequest = {},
  ) =>
    apiRequest<Record<string, unknown>>(
      `/tenants/${encodeURIComponent(tenant)}/integrations/sync/${encodeURIComponent(provider)}`,
      { method: "POST", body: payload },
    ),
  getNexusSummary: (tenant: string, query?: { year?: number; company?: string }) =>
    apiRequest<NexusSummaryResponse>(
      `/tenants/${encodeURIComponent(tenant)}/integrations/nexus/summary`,
      { query },
    ),
  generateNacha: (
    tenant: string,
    payload: Record<string, unknown>,
    query?: { company?: string; format?: "json" },
  ) =>
    apiRequest<Record<string, unknown>>(
      `/tenants/${encodeURIComponent(tenant)}/integrations/nacha`,
      { method: "POST", body: payload, query: { format: "json", ...query } },
    ),
  downloadNacha: (
    tenant: string,
    payload: Record<string, unknown>,
    query?: { company?: string },
  ) =>
    apiDownloadBinary(`/tenants/${encodeURIComponent(tenant)}/integrations/nacha`, {
      method: "POST",
      body: payload,
      query: { ...query, download: true },
      accept: "text/plain",
    }),
  evaluateNexus: (tenant: string, payload: Record<string, unknown>) =>
    apiRequest<Record<string, unknown>>(
      `/tenants/${encodeURIComponent(tenant)}/integrations/nexus/evaluate`,
      { method: "POST", body: payload },
    ),
  createPaymentLink: (tenant: string, payload: Record<string, unknown>) =>
    apiRequest<Record<string, unknown>>(
      `/tenants/${encodeURIComponent(tenant)}/integrations/payments/link`,
      { method: "POST", body: payload },
    ),
  exportEcoToJira: (tenant: string, body: ExportEcoToJiraRequest) =>
    apiRequest<ExportEcoToJiraResponse>(
      `/tenants/${encodeURIComponent(tenant)}/integrations/jira/export-eco`,
      { method: "POST", body },
    ),

  // Migrations (Real `/migrations/quickbooks`, `/migrations/pcmars` & `/migrations/sap`)
  migrateQuickbooks: (tenant: string, payload: Record<string, unknown>) =>
    apiRequest<Record<string, unknown>>(
      `/tenants/${encodeURIComponent(tenant)}/migrations/quickbooks`,
      { method: "POST", body: payload },
    ),
  migratePcMars: (tenant: string, body: PcMarsMigrationRequest | Record<string, unknown>) =>
    apiRequest<PcMarsMigrationReport>(
      `/tenants/${encodeURIComponent(tenant)}/migrations/pcmars`,
      { method: "POST", body },
    ),
  migrateSap: (tenant: string, payload: Record<string, unknown>) =>
    apiRequest<Record<string, unknown>>(
      `/tenants/${encodeURIComponent(tenant)}/migrations/sap`,
      { method: "POST", body: payload },
    ),

  // Production HANA SQL Full-Copy Sandbox (`/api/tenants/{tenant}/hana/*`)
  hanaImport: (tenant: string, payload: HanaImportRequest) =>
    apiRequest<Record<string, unknown>>(`/tenants/${encodeURIComponent(tenant)}/hana/import`, {
      method: "POST",
      body: payload,
    }),
  getHanaCoverage: (tenant: string) =>
    apiRequest<HanaCoverageResponse>(`/tenants/${encodeURIComponent(tenant)}/hana/coverage`),
  getHanaCustomTableRows: (
    tenant: string,
    table: string,
    query?: { limit?: number; offset?: number },
  ) =>
    apiRequest<HanaCustomTableRowsResponse>(
      `/tenants/${encodeURIComponent(tenant)}/hana/custom-tables/${encodeURIComponent(table)}`,
      { query },
    ),
  getHanaLineage: (tenant: string, entity: string, id: string) =>
    apiRequest<HanaLineageResponse>(
      `/tenants/${encodeURIComponent(tenant)}/hana/lineage/${encodeURIComponent(entity)}/${encodeURIComponent(id)}`,
    ),
  searchHanaExtensions: (tenant: string, q: string) =>
    apiRequest<HanaExtensionSearchResponse>(
      `/tenants/${encodeURIComponent(tenant)}/hana/search-extensions`,
      { query: { q } },
    ),
  getHanaSalesOrders: (tenant: string) =>
    apiRequest<Record<string, unknown>>(
      `/tenants/${encodeURIComponent(tenant)}/hana/sales/orders`,
    ),
  simulateHanaCreditRelease: (
    tenant: string,
    id: string,
    payload: { release?: boolean; note?: string } = { release: true },
  ) =>
    apiRequest<Record<string, unknown>>(
      `/tenants/${encodeURIComponent(tenant)}/hana/sales/orders/${encodeURIComponent(id)}/simulate-release`,
      { method: "POST", body: payload },
    ),
  getHanaSpecialStock: (tenant: string) =>
    apiRequest<Record<string, unknown>>(
      `/tenants/${encodeURIComponent(tenant)}/hana/mrp/special-stock`,
    ),
  getHanaMrpPlan: (tenant: string, query?: { plant?: string; as_of?: string }) =>
    apiRequest<Record<string, unknown>>(`/tenants/${encodeURIComponent(tenant)}/hana/mrp/plan`, {
      query,
    }),
  getHanaProcureOrders: (tenant: string) =>
    apiRequest<Record<string, unknown>>(
      `/tenants/${encodeURIComponent(tenant)}/hana/procure/orders`,
    ),
  getHanaFinanceLedgers: (
    tenant: string,
    query?: { company?: string; ledger?: "0L" | "2L" | "compare"; as_of?: string },
  ) =>
    apiRequest<Record<string, unknown>>(
      `/tenants/${encodeURIComponent(tenant)}/hana/finance/ledgers`,
      { query },
    ),
  getHanaFinanceGrIr: (tenant: string, query?: { company?: string }) =>
    apiRequest<Record<string, unknown>>(
      `/tenants/${encodeURIComponent(tenant)}/hana/finance/gr-ir`,
      { query },
    ),
  getHanaFinanceControlling: (tenant: string, query?: { company?: string }) =>
    apiRequest<Record<string, unknown>>(
      `/tenants/${encodeURIComponent(tenant)}/hana/finance/controlling`,
      { query },
    ),
  getHanaTreasury: (tenant: string, query?: { company?: string }) =>
    apiRequest<HanaTreasuryResponse>(
      `/tenants/${encodeURIComponent(tenant)}/hana/finance/treasury`,
      { query },
    ),
  getHanaChangeAudit: (
    tenant: string,
    query?: { company?: string; table?: string; limit?: number },
  ) =>
    apiRequest<HanaChangeAuditResponse>(
      `/tenants/${encodeURIComponent(tenant)}/hana/finance/change-audit`,
      { query },
    ),
  getHanaWmPmQm: (tenant: string, query?: { plant?: string }) =>
    apiRequest<HanaWmPmQmResponse>(
      `/tenants/${encodeURIComponent(tenant)}/hana/ops/wm-pm-qm`,
      { query },
    ),
  getHanaEngineeringPlm: (tenant: string) =>
    apiRequest<Record<string, unknown>>(
      `/tenants/${encodeURIComponent(tenant)}/hana/engineering/plm`,
    ),
  validateHanaPlantOrder: (tenant: string, payload: HanaValidatePlantOrderRequest) =>
    apiRequest<Record<string, unknown>>(
      `/tenants/${encodeURIComponent(tenant)}/hana/engineering/validate-order`,
      { method: "POST", body: payload },
    ),
  getHanaCompareSource: (tenant: string) =>
    apiRequest<HanaCompareSourceResponse>(
      `/tenants/${encodeURIComponent(tenant)}/hana/compare-source`,
    ),
  postHanaCompareSource: (
    tenant: string,
    payload: HanaCompareSourceRequest | Record<string, unknown>,
  ) =>
    apiRequest<HanaCompareSourceResponse>(
      `/tenants/${encodeURIComponent(tenant)}/hana/compare-source`,
      { method: "POST", body: payload },
    ),
  resetHanaSnapshot: (tenant: string) =>
    apiRequest<Record<string, unknown>>(
      `/tenants/${encodeURIComponent(tenant)}/hana/reset-snapshot`,
      { method: "POST" },
    ),

  // Schedule F, production PDFs, PDM unlock/references, planner draft PO, and 8D CAPA
  getScheduleF: (
    tenant: string,
    params?: {
      tax_year?: number | string;
      year?: number | string;
      from?: string;
      to?: string;
      basis?: "cash" | "accrual";
      company?: string;
    },
  ) =>
    apiRequest<Record<string, unknown>>(
      `/tenants/${encodeURIComponent(tenant)}/finance/schedule-f`,
      {
        query: params
          ? {
              company: params.company,
              from: params.from,
              to: params.to,
              tax_year: params.tax_year,
              year: params.tax_year === undefined ? params.year : undefined,
              basis: params.basis,
            }
          : undefined,
      },
    ),

  downloadSalesOrderAckPdf: (tenant: string, orderId: string) =>
    apiDownloadBinary(
      `/tenants/${encodeURIComponent(tenant)}/sales/orders/${encodeURIComponent(orderId)}/acknowledgement.pdf`,
      { accept: "application/pdf" },
    ),

  downloadEcoPacketPdf: (tenant: string, ecoId: string) =>
    apiDownloadBinary(
      `/tenants/${encodeURIComponent(tenant)}/ecm/ecos/${encodeURIComponent(ecoId)}/packet.pdf`,
      { accept: "application/pdf" },
    ),

  downloadNcrReportPdf: (tenant: string, ncrId: string) =>
    apiDownloadBinary(
      `/tenants/${encodeURIComponent(tenant)}/quality/ncrs/${encodeURIComponent(ncrId)}/report.pdf`,
      { accept: "application/pdf" },
    ),

  downloadCapa8dPdf: (tenant: string, capaId: string) =>
    apiDownloadBinary(
      `/tenants/${encodeURIComponent(tenant)}/quality/capas/${encodeURIComponent(capaId)}/8d.pdf`,
      { accept: "application/pdf" },
    ),

  batchPrintChecksPdf: (tenant: string, payload: Record<string, unknown>) =>
    apiDownloadBinary(
      `/tenants/${encodeURIComponent(tenant)}/docs/checks/batch`,
      { method: "POST", body: payload, accept: "application/pdf" },
    ),

  undoFileCheckout: (tenant: string, fileId: string) =>
    apiRequest<FilePdmMutationResponse>(
      `/tenants/${encodeURIComponent(tenant)}/files/${encodeURIComponent(fileId)}/undo-checkout`,
      { method: "POST" },
    ),

  forceUnlockFile: (tenant: string, fileId: string) =>
    apiRequest<FilePdmMutationResponse>(
      `/tenants/${encodeURIComponent(tenant)}/files/${encodeURIComponent(fileId)}/force-unlock`,
      { method: "POST" },
    ),

  getFileReferences: (tenant: string, fileId: string) =>
    apiRequest<{
      contains?: Array<{ file_id: string; filename?: string; revision?: string; pdm_state?: string }>;
      where_used?: Array<{ file_id: string; filename?: string; revision?: string; pdm_state?: string }>;
    }>(
      `/tenants/${encodeURIComponent(tenant)}/files/${encodeURIComponent(fileId)}/references`,
    ),

  createProcurePurchaseOrder: (tenant: string, payload: Record<string, unknown>) =>
    apiRequest<Record<string, unknown>>(
      `/tenants/${encodeURIComponent(tenant)}/procure/purchase-orders`,
      { method: "POST", body: payload },
    ),

  patchQualityCapa8d: (tenant: string, capaId: string, payload: Record<string, unknown>) =>
    apiRequest<{ capa: QualityCapaDto }>(
      `/tenants/${encodeURIComponent(tenant)}/quality/capas/${encodeURIComponent(capaId)}/8d`,
      { method: "PATCH", body: payload },
    ),

  // Cross-department escalation hub
  listHubEscalations: (
    tenant: string,
    query?: Record<string, string | number | boolean | undefined>,
  ) =>
    apiRequest<Record<string, unknown>>(
      `/tenants/${encodeURIComponent(tenant)}/escalations`,
      { query },
    ),

  createHubEscalation: (tenant: string, payload: Record<string, unknown>) =>
    apiRequest<Record<string, unknown>>(
      `/tenants/${encodeURIComponent(tenant)}/escalations`,
      { method: "POST", body: payload },
    ),

  getHubEscalation: (tenant: string, escalationId: string) =>
    apiRequest<Record<string, unknown>>(
      `/tenants/${encodeURIComponent(tenant)}/escalations/${encodeURIComponent(escalationId)}`,
    ),

  patchHubEscalation: (
    tenant: string,
    escalationId: string,
    payload: Record<string, unknown>,
  ) =>
    apiRequest<Record<string, unknown>>(
      `/tenants/${encodeURIComponent(tenant)}/escalations/${encodeURIComponent(escalationId)}`,
      { method: "PATCH", body: payload },
    ),

  addHubEscalationComment: (
    tenant: string,
    escalationId: string,
    payload: { body: string; parent_comment_id?: string | null; internal_only?: boolean },
  ) =>
    apiRequest<Record<string, unknown>>(
      `/tenants/${encodeURIComponent(tenant)}/escalations/${encodeURIComponent(escalationId)}/comments`,
      { method: "POST", body: payload },
    ),

  addHubEscalationAttachment: (
    tenant: string,
    escalationId: string,
    payload: Record<string, unknown>,
  ) =>
    apiRequest<Record<string, unknown>>(
      `/tenants/${encodeURIComponent(tenant)}/escalations/${encodeURIComponent(escalationId)}/attachments`,
      { method: "POST", body: payload },
    ),

  resolveHubEscalation: (
    tenant: string,
    escalationId: string,
    payload: { resolution_note: string; status?: "resolved" | "closed" },
  ) =>
    apiRequest<Record<string, unknown>>(
      `/tenants/${encodeURIComponent(tenant)}/escalations/${encodeURIComponent(escalationId)}/resolve`,
      { method: "POST", body: payload },
    ),

  // Sales order rescue workarounds and in-place variant reconfigure
  splitSalesOrderLine: (
    tenant: string,
    orderId: string,
    payload: {
      line_no: number;
      ship_now_qty: string | number;
      backorder_requested_date?: string;
      split_to_new_order?: boolean;
      notes?: string;
    },
  ) =>
    apiRequest<Record<string, unknown>>(
      `/tenants/${encodeURIComponent(tenant)}/sales/orders/${encodeURIComponent(orderId)}/split-line`,
      { method: "POST", body: payload },
    ),

  swapSalesOrderLineSku: (
    tenant: string,
    orderId: string,
    lineNo: number,
    payload: {
      substitute_item_id: string;
      unit_price?: string;
      description?: string;
      reason?: string;
    },
  ) =>
    apiRequest<Record<string, unknown>>(
      `/tenants/${encodeURIComponent(tenant)}/sales/orders/${encodeURIComponent(orderId)}/lines/${lineNo}/swap-sku`,
      { method: "POST", body: payload },
    ),

  overrideSalesOrderLinePlant: (
    tenant: string,
    orderId: string,
    lineNo: number,
    payload: { fulfillment_plant_id: string; reason?: string },
  ) =>
    apiRequest<Record<string, unknown>>(
      `/tenants/${encodeURIComponent(tenant)}/sales/orders/${encodeURIComponent(orderId)}/lines/${lineNo}/plant`,
      { method: "PATCH", body: payload },
    ),

  reconfigureSalesOrderLine: (
    tenant: string,
    orderId: string,
    lineNo: number,
    payload: Record<string, unknown>,
  ) =>
    apiRequest<Record<string, unknown>>(
      `/tenants/${encodeURIComponent(tenant)}/sales/orders/${encodeURIComponent(orderId)}/lines/${lineNo}/reconfigure`,
      { method: "POST", body: payload },
    ),

  // CRM opportunities, forecast, activities, ship-to locations, blanket orders, quote revisions, and RMAs
  listCrmOpportunities: (tenant: string, query?: Record<string, string | undefined>) =>
    apiRequest<Record<string, unknown>>(
      `/tenants/${encodeURIComponent(tenant)}/crm/opportunities`,
      { query },
    ),

  createCrmOpportunity: (tenant: string, payload: Record<string, unknown>) =>
    apiRequest<Record<string, unknown>>(
      `/tenants/${encodeURIComponent(tenant)}/crm/opportunities`,
      { method: "POST", body: payload },
    ),

  patchCrmOpportunity: (tenant: string, oppId: string, payload: Record<string, unknown>) =>
    apiRequest<Record<string, unknown>>(
      `/tenants/${encodeURIComponent(tenant)}/crm/opportunities/${encodeURIComponent(oppId)}`,
      { method: "PATCH", body: payload },
    ),

  getCrmForecast: (tenant: string) =>
    apiRequest<Record<string, unknown>>(
      `/tenants/${encodeURIComponent(tenant)}/crm/forecast`,
    ),

  listCustomerActivities: (tenant: string, customerId: string) =>
    apiRequest<Record<string, unknown>>(
      `/tenants/${encodeURIComponent(tenant)}/crm/customers/${encodeURIComponent(customerId)}/activities`,
    ),

  createCustomerActivity: (
    tenant: string,
    customerId: string,
    payload: Record<string, unknown>,
  ) =>
    apiRequest<Record<string, unknown>>(
      `/tenants/${encodeURIComponent(tenant)}/crm/customers/${encodeURIComponent(customerId)}/activities`,
      { method: "POST", body: payload },
    ),

  patchCrmActivity: (tenant: string, activityId: string, payload: Record<string, unknown>) =>
    apiRequest<Record<string, unknown>>(
      `/tenants/${encodeURIComponent(tenant)}/crm/activities/${encodeURIComponent(activityId)}`,
      { method: "PATCH", body: payload },
    ),

  listCrmFollowUps: (tenant: string) =>
    apiRequest<Record<string, unknown>>(
      `/tenants/${encodeURIComponent(tenant)}/crm/follow-ups`,
    ),

  getCustomerOwner: (tenant: string, customerId: string) =>
    apiRequest<Record<string, unknown>>(
      `/tenants/${encodeURIComponent(tenant)}/crm/customers/${encodeURIComponent(customerId)}/owner`,
    ),

  patchCustomerOwner: (
    tenant: string,
    customerId: string,
    payload: Record<string, unknown>,
  ) =>
    apiRequest<Record<string, unknown>>(
      `/tenants/${encodeURIComponent(tenant)}/crm/customers/${encodeURIComponent(customerId)}/owner`,
      { method: "PATCH", body: payload },
    ),

  listCustomerShipTo: (tenant: string, customerId: string) =>
    apiRequest<Record<string, unknown>>(
      `/tenants/${encodeURIComponent(tenant)}/crm/customers/${encodeURIComponent(customerId)}/ship-to`,
    ),

  createCustomerShipTo: (
    tenant: string,
    customerId: string,
    payload: Record<string, unknown>,
  ) =>
    apiRequest<Record<string, unknown>>(
      `/tenants/${encodeURIComponent(tenant)}/crm/customers/${encodeURIComponent(customerId)}/ship-to`,
      { method: "POST", body: payload },
    ),

  updateCustomerShipTo: (
    tenant: string,
    customerId: string,
    locId: string,
    payload: Record<string, unknown>,
  ) =>
    apiRequest<Record<string, unknown>>(
      `/tenants/${encodeURIComponent(tenant)}/crm/customers/${encodeURIComponent(customerId)}/ship-to/${encodeURIComponent(locId)}`,
      { method: "PUT", body: payload },
    ),

  deleteCustomerShipTo: (tenant: string, customerId: string, locId: string) =>
    apiRequest<Record<string, unknown>>(
      `/tenants/${encodeURIComponent(tenant)}/crm/customers/${encodeURIComponent(customerId)}/ship-to/${encodeURIComponent(locId)}`,
      { method: "DELETE" },
    ),

  listBlanketOrders: (tenant: string, query?: Record<string, string | undefined>) =>
    apiRequest<Record<string, unknown>>(
      `/tenants/${encodeURIComponent(tenant)}/crm/blanket-orders`,
      { query },
    ),

  createBlanketOrder: (tenant: string, payload: Record<string, unknown>) =>
    apiRequest<Record<string, unknown>>(
      `/tenants/${encodeURIComponent(tenant)}/crm/blanket-orders`,
      { method: "POST", body: payload },
    ),

  releaseBlanketOrder: (
    tenant: string,
    blanketId: string,
    payload: Record<string, unknown>,
  ) =>
    apiRequest<Record<string, unknown>>(
      `/tenants/${encodeURIComponent(tenant)}/crm/blanket-orders/${encodeURIComponent(blanketId)}/releases`,
      { method: "POST", body: payload },
    ),

  listQuoteRevisions: (tenant: string, quoteId: string) =>
    apiRequest<Record<string, unknown>>(
      `/tenants/${encodeURIComponent(tenant)}/crm/quotes/${encodeURIComponent(quoteId)}/revisions`, { query: withLocalDay() },
    ),

  reviseQuote: (tenant: string, quoteId: string, payload?: Record<string, unknown>) =>
    apiRequest<Record<string, unknown>>(
      `/tenants/${encodeURIComponent(tenant)}/crm/quotes/${encodeURIComponent(quoteId)}/revise`,
      { method: "POST", body: withLocalDay(payload) },
    ),

  sendQuote: (tenant: string, quoteId: string, payload?: Record<string, unknown>) =>
    apiRequest<Record<string, unknown>>(
      `/tenants/${encodeURIComponent(tenant)}/crm/quotes/${encodeURIComponent(quoteId)}/send`,
      { method: "POST", body: withLocalDay(payload) },
    ),

  acceptQuote: (tenant: string, quoteId: string, payload?: Record<string, unknown>) =>
    apiRequest<Record<string, unknown>>(
      `/tenants/${encodeURIComponent(tenant)}/crm/quotes/${encodeURIComponent(quoteId)}/accept`,
      { method: "POST", body: withLocalDay(payload) },
    ),

  expireQuote: (tenant: string, quoteId: string, payload?: Record<string, unknown>) =>
    apiRequest<Record<string, unknown>>(
      `/tenants/${encodeURIComponent(tenant)}/crm/quotes/${encodeURIComponent(quoteId)}/expire`,
      { method: "POST", body: withLocalDay(payload) },
    ),

  listCrmRmas: (tenant: string, query?: Record<string, string | undefined>) =>
    apiRequest<Record<string, unknown>>(
      `/tenants/${encodeURIComponent(tenant)}/crm/rmas`,
      { query },
    ),

  createCrmRma: (tenant: string, payload: Record<string, unknown>) =>
    apiRequest<Record<string, unknown>>(
      `/tenants/${encodeURIComponent(tenant)}/crm/rmas`,
      { method: "POST", body: payload },
    ),

  receiveCrmRma: (tenant: string, rmaId: string, payload: Record<string, unknown>) =>
    apiRequest<Record<string, unknown>>(
      `/tenants/${encodeURIComponent(tenant)}/crm/rmas/${encodeURIComponent(rmaId)}/receive`,
      { method: "POST", body: payload },
    ),

  issueCrmRmaCreditMemo: (tenant: string, rmaId: string, payload?: Record<string, unknown>) =>
    apiRequest<Record<string, unknown>>(
      `/tenants/${encodeURIComponent(tenant)}/crm/rmas/${encodeURIComponent(rmaId)}/credit-memo`,
      { method: "POST", body: payload ?? {} },
    ),

  // 2D drawing redlining, comparison, and special-order ECO impact
  listFileRedlines: (tenant: string, fileId: string) =>
    apiRequest<Record<string, unknown>>(
      `/tenants/${encodeURIComponent(tenant)}/files/${encodeURIComponent(fileId)}/redlines`,
    ),

  createFileRedline: (tenant: string, fileId: string, payload: Record<string, unknown>) =>
    apiRequest<Record<string, unknown>>(
      `/tenants/${encodeURIComponent(tenant)}/files/${encodeURIComponent(fileId)}/redlines`,
      { method: "POST", body: payload },
    ),

  patchFileRedline: (
    tenant: string,
    fileId: string,
    redlineId: string,
    payload: Record<string, unknown>,
  ) =>
    apiRequest<Record<string, unknown>>(
      `/tenants/${encodeURIComponent(tenant)}/files/${encodeURIComponent(fileId)}/redlines/${encodeURIComponent(redlineId)}`,
      { method: "PATCH", body: payload },
    ),

  deleteFileRedline: (tenant: string, fileId: string, redlineId: string) =>
    apiRequest<Record<string, unknown>>(
      `/tenants/${encodeURIComponent(tenant)}/files/${encodeURIComponent(fileId)}/redlines/${encodeURIComponent(redlineId)}`,
      { method: "DELETE" },
    ),

  compareDrawings: (tenant: string, beforeFileId: string, afterFileId: string) =>
    apiRequest<Record<string, unknown>>(
      `/tenants/${encodeURIComponent(tenant)}/cad/drawings/compare`,
      { query: { before_file_id: beforeFileId, after_file_id: afterFileId } },
    ),

  linkEcoToSalesOrder: (tenant: string, ecoId: string, payload: Record<string, unknown>) =>
    apiRequest<Record<string, unknown>>(
      `/tenants/${encodeURIComponent(tenant)}/ecm/ecos/${encodeURIComponent(ecoId)}/link-sales-order`,
      { method: "POST", body: payload },
    ),

  getEcoSpecialOrderImpact: (tenant: string, ecoId: string) =>
    apiRequest<Record<string, unknown>>(
      `/tenants/${encodeURIComponent(tenant)}/ecm/ecos/${encodeURIComponent(ecoId)}/special-order-impact`,
    ),

  // Non-stock procurement, one-time vendor requests, buyer queue, and multi-plant visibility
  createNonStockRequisition: (tenant: string, payload: Record<string, unknown>) =>
    apiRequest<Record<string, unknown>>(
      `/tenants/${encodeURIComponent(tenant)}/procure/requisitions/non-stock`,
      { method: "POST", body: payload },
    ),

  listOneTimeVendorRequests: (tenant: string, query?: Record<string, string | undefined>) =>
    apiRequest<Record<string, unknown>>(
      `/tenants/${encodeURIComponent(tenant)}/procure/one-time-vendor-requests`,
      { query },
    ),

  createOneTimeVendorRequest: (tenant: string, payload: Record<string, unknown>) =>
    apiRequest<Record<string, unknown>>(
      `/tenants/${encodeURIComponent(tenant)}/procure/one-time-vendor-requests`,
      { method: "POST", body: payload },
    ),

  approveOneTimeVendorRequest: (
    tenant: string,
    otvId: string,
    payload?: Record<string, unknown>,
  ) =>
    apiRequest<Record<string, unknown>>(
      `/tenants/${encodeURIComponent(tenant)}/procure/one-time-vendor-requests/${encodeURIComponent(otvId)}/approve`,
      { method: "POST", body: payload ?? {} },
    ),

  rejectOneTimeVendorRequest: (
    tenant: string,
    otvId: string,
    payload: { reason?: string },
  ) =>
    apiRequest<Record<string, unknown>>(
      `/tenants/${encodeURIComponent(tenant)}/procure/one-time-vendor-requests/${encodeURIComponent(otvId)}/reject`,
      { method: "POST", body: payload },
    ),

  getBuyerQueue: (tenant: string) =>
    apiRequest<Record<string, unknown>>(
      `/tenants/${encodeURIComponent(tenant)}/procure/buyer-queue`,
    ),

  getNonStockTrace: (tenant: string, prId: string) =>
    apiRequest<Record<string, unknown>>(
      `/tenants/${encodeURIComponent(tenant)}/procure/non-stock/${encodeURIComponent(prId)}/trace`,
    ),

  getMultiPlantStock: (tenant: string, query?: Record<string, string | undefined>) =>
    apiRequest<Record<string, unknown>>(
      `/tenants/${encodeURIComponent(tenant)}/ops/multi-plant-stock`,
      { query: withLocalDay(query) },
    ),

  expediteTransfer: (tenant: string, payload: Record<string, unknown>) =>
    apiRequest<Record<string, unknown>>(
      `/tenants/${encodeURIComponent(tenant)}/ops/transfers/expedite`,
      { method: "POST", body: withLocalDay(payload) },
    ),

  shipTransfer: (tenant: string, transferId: string, payload: Record<string, unknown> = {}) =>
    apiRequest<Record<string, unknown>>(
      `/tenants/${encodeURIComponent(tenant)}/ops/transfers/${encodeURIComponent(transferId)}/ship`,
      { method: "POST", body: withLocalDay(payload) },
    ),

  receiveTransfer: (tenant: string, transferId: string, payload: Record<string, unknown> = {}) =>
    apiRequest<Record<string, unknown>>(
      `/tenants/${encodeURIComponent(tenant)}/ops/transfers/${encodeURIComponent(transferId)}/receive`,
      { method: "POST", body: withLocalDay(payload) },
    ),

  deliverOfflineMutation: async (item: OfflineQueuedMutation): Promise<void> => {
    await apiRequest(item.endpoint, {
      method: "POST",
      body: item.payload,
      headers: { "Idempotency-Key": item.id },
    });
    if (item.attachment) {
      const tenantSlug = item.tenantSlug ?? item.tenant;
      const kind = item.attachmentKind ?? item.attachment.kind ?? "receipt";
      if (kind === "visit_proof" || kind === "private_photo") {
        await apiRequest(
          `/tenants/${encodeURIComponent(tenantSlug)}/books/op/books.service.visits.attach_photo`,
          {
            method: "POST",
            body: {
              visit_id: String(item.payload.visit_id ?? item.id),
              kind: kind === "private_photo" ? "private" : "after",
              filename: item.attachment.filename,
              mime_type: item.attachment.mimeType,
              content_base64: item.attachment.contentBase64,
            },
            headers: { "Idempotency-Key": `${item.id}-visit-photo` },
          },
        );
      } else {
        await apiRequest(
          `/tenants/${encodeURIComponent(tenantSlug)}/books/op/books.receipts.ingest`,
          {
            method: "POST",
            body: {
              filename: item.attachment.filename,
              mime_type: item.attachment.mimeType,
              content_base64: item.attachment.contentBase64,
              raw_text: `Field visit ${item.id} attachment`,
            },
            headers: { "Idempotency-Key": `${item.id}-receipt` },
          },
        );
      }
    }
  },
};
