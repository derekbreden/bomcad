/**
 * Bomcad v2 Typed HTTP Client (`/api/v2/*`)
 *
 * - Consumes generated OpenAPI types from `src/api/generated/schema.d.ts`.
 * - Unwraps `{ ok: true, data }` and raises structured `BomcadApiError` for `{ ok: false, error }`.
 * - Supports HttpOnly session cookies (`credentials: "include"`), Bearer tokens, Tauri v2
 *   `get_local_server_info` + `bomcad://deep-link` event listeners, and automatic local
 *   loopback-exchange (`/api/v2/auth/loopback-exchange`).
 * - Handles binary PDF / ZIP / ACH downloads and binary ArrayBuffer->base64 uploads cleanly.
 */

import type { components } from "./generated/schema";
import type { BusinessProfile, MasterEntitySlug, TenantSummary } from "../types/domain";
import type { OfflineQueuedMutation } from "../offline/queue";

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
  const message = err instanceof Error ? err.message : String(err);
  return {
    code: "REQUEST_FAILED",
    message,
    title: "REQUEST_FAILED",
  };
}

const TOKEN_STORAGE_KEY = "bomcad.auth.token";

export interface TauriLocalServerInfo {
  origin?: string;
  apiV2Base?: string;
  api_v2_base?: string;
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
        info.apiV2Base?.trim() ||
        info.api_v2_base?.trim() ||
        (info.origin ? `${info.origin.replace(/\/+$/, "")}/api/v2` : undefined);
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
  return "/api/v2";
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
        throw new BomcadApiError(response.status, "HTTP_ERROR", text.slice(0, 240));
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
      errObj?.message ?? response.statusText ?? "Request failed",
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
      envelope.error?.message ?? "API returned ok=false",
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
 * `/api/v2/auth/loopback-exchange`, and scrubs the token from the browser URL bar.
 */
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
  email?: string;
  display_name?: string;
  auth_method?: string;
  auth_mode?: string;
  is_agent?: boolean;
  tenants: string[];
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
  alerts?: Array<{
    id?: string;
    severity?: string;
    title: string;
    detail?: string;
    destination?: string;
  }>;
  [key: string]: unknown;
}

export interface HanaImportRequest {
  source_kind: "bkq_fixture" | "sqlite" | "csv_tables" | "http_sql";
  mandt?: string;
  mask_pii?: boolean;
  as_of_date?: string;
  commit?: boolean;
  source_path?: string;
  tables?: Record<string, string>;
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
  order_type?: "PO" | "WO";
  qty?: string;
}

export const bomcadApi = {
  // Health & Auth
  health: async (): Promise<{ status: string; version?: string }> => {
    const res = await apiRequest<unknown>("/health");
    if (
      !res ||
      typeof res !== "object" ||
      typeof (res as { status?: unknown }).status !== "string"
    ) {
      throw new BomcadApiError(503, "NON_API_RESPONSE", "Health endpoint did not return JSON status");
    }
    return res as { status: string; version?: string };
  },
  authMe: () => apiRequest<AuthMeResponse>("/auth/me"),
  login: (email: string, password: string) =>
    apiRequest<{ user: { user_id: string; email: string; display_name: string }; tenants: string[] }>(
      "/auth/login",
      { method: "POST", body: { email, password } },
    ),
  register: (email: string, displayName: string, password: string) =>
    apiRequest<{ user: { user_id: string; email: string; display_name: string } }>("/auth/register", {
      method: "POST",
      body: { email, display_name: displayName, password },
    }),
  logout: () => apiRequest<{ logged_out: boolean }>("/auth/logout", { method: "POST" }),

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
  getTenant: (tenant: string) => apiRequest<TenantSummary>(`/tenants/${encodeURIComponent(tenant)}`),
  getOverview: (
    tenant: string,
    query?: { area?: string; company?: string; plant?: string },
  ) =>
    apiRequest<OverviewResponse>(`/tenants/${encodeURIComponent(tenant)}/overview`, {
      query,
    }),

  // Master Data (21 entity kinds + Chart of Accounts)
  listMaster: <T = Record<string, unknown>>(
    tenant: string,
    kind: MasterEntitySlug,
    query?: { company?: string; search?: string; include_archived?: boolean; limit?: number },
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
  downloadCpaZip: (
    tenant: string,
    query: { from?: string; to?: string; profile?: string; company?: string },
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

  // MRP / APS / Planning / Maintenance
  getMd04: (tenant: string, query?: { plant?: string; company?: string; planning_date?: string }) =>
    apiRequest<Record<string, unknown>>(`/tenants/${encodeURIComponent(tenant)}/mrp/md04`, { query }),
  getMd07: (
    tenant: string,
    query?: { controller?: string; plant?: string; company?: string; planning_date?: string },
  ) =>
    apiRequest<Record<string, unknown>>(`/tenants/${encodeURIComponent(tenant)}/mrp/md07`, { query }),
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
  postMaintenanceBreakdown: (tenant: string, payload: Record<string, unknown>) =>
    apiRequest<Record<string, unknown>>(
      `/tenants/${encodeURIComponent(tenant)}/maintenance/breakdowns`,
      { method: "POST", body: payload },
    ),

  // Ledger, Remnants, MES, Sales Quote Matrix, Landed Cost
  getStockLedger: (tenant: string, query?: { company?: string; plant?: string; part_id?: string }) =>
    apiRequest<Record<string, unknown>>(`/tenants/${encodeURIComponent(tenant)}/ledger/stock`, {
      query,
    }),
  getRemnants: (tenant: string, query?: { company?: string; plant?: string }) =>
    apiRequest<Record<string, unknown>>(`/tenants/${encodeURIComponent(tenant)}/ledger/remnants`, {
      query,
    }),
  cutRemnant: (tenant: string, payload: Record<string, unknown>) =>
    apiRequest<Record<string, unknown>>(
      `/tenants/${encodeURIComponent(tenant)}/ledger/remnants/cut`,
      { method: "POST", body: payload },
    ),
  postMesClock: (tenant: string, payload: Record<string, unknown>) =>
    apiRequest<Record<string, unknown>>(`/tenants/${encodeURIComponent(tenant)}/mes/clock`, {
      method: "POST",
      body: payload,
    }),
  postScrapRemake: (tenant: string, payload: Record<string, unknown>) =>
    apiRequest<Record<string, unknown>>(
      `/tenants/${encodeURIComponent(tenant)}/ops/scrap-remake`,
      { method: "POST", body: payload },
    ),
  postLandedCost: (tenant: string, payload: Record<string, unknown>) =>
    apiRequest<Record<string, unknown>>(
      `/tenants/${encodeURIComponent(tenant)}/procure/landed-cost`,
      { method: "POST", body: payload },
    ),
  postQuoteMatrix: (tenant: string, payload: Record<string, unknown>) =>
    apiRequest<Record<string, unknown>>(
      `/tenants/${encodeURIComponent(tenant)}/sales/quote-matrix`,
      { method: "POST", body: payload },
    ),

  // White-Label PDF & Honest Compliance Generators
  downloadCheckPdf: (tenant: string, payload: Record<string, unknown>) =>
    apiDownloadBinary(`/tenants/${encodeURIComponent(tenant)}/docs/check`, {
      method: "POST",
      body: payload,
      accept: "application/pdf",
    }),
  downloadQuotePdf: (tenant: string, payload: Record<string, unknown>) =>
    apiDownloadBinary(`/tenants/${encodeURIComponent(tenant)}/docs/quote`, {
      method: "POST",
      body: payload,
      accept: "application/pdf",
    }),
  downloadTravelerPdf: (tenant: string, payload: Record<string, unknown>) =>
    apiDownloadBinary(`/tenants/${encodeURIComponent(tenant)}/docs/traveler`, {
      method: "POST",
      body: payload,
      accept: "application/pdf",
    }),
  downloadInvoicePdf: (tenant: string, payload: Record<string, unknown>) =>
    apiDownloadBinary(`/tenants/${encodeURIComponent(tenant)}/docs/invoice`, {
      method: "POST",
      body: payload,
      accept: "application/pdf",
    }),
  downloadFaiPdf: (tenant: string, payload: Record<string, unknown>) =>
    apiDownloadBinary(`/tenants/${encodeURIComponent(tenant)}/docs/fai`, {
      method: "POST",
      body: payload,
      accept: "application/pdf",
    }),
  downloadCocPdf: (tenant: string, payload: Record<string, unknown>) =>
    apiDownloadBinary(`/tenants/${encodeURIComponent(tenant)}/docs/coc`, {
      method: "POST",
      body: payload,
      accept: "application/pdf",
    }),
  downloadCertPacketPdf: (tenant: string, payload: Record<string, unknown>) =>
    apiDownloadBinary(`/tenants/${encodeURIComponent(tenant)}/docs/cert-packet`, {
      method: "POST",
      body: payload,
      accept: "application/pdf",
    }),

  // CAD Bridge, CNC Analysis, NC Toolpath Analysis, Compare-ECO
  cadSync: (tenant: string, payload: { project_root: string; company?: string; plant?: string }) =>
    apiRequest<Record<string, unknown>>(`/tenants/${encodeURIComponent(tenant)}/cad/sync`, {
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

  // Wave 3 ProposalBus, External Integrations & Migrations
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

  // External Integrations (Real `/integrations/status`, `/nacha`, `/nexus/evaluate`, `/1099/iris`, `/payments/link`)
  getIntegrationsStatus: (tenant: string, query?: { company?: string }) =>
    apiRequest<IntegrationsStatusResponse>(
      `/tenants/${encodeURIComponent(tenant)}/integrations/status`,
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
  export1099Iris: (
    tenant: string,
    payload: Record<string, unknown>,
    query?: { company?: string; format?: "csv" | "xml"; download?: boolean },
  ) =>
    apiRequest<Record<string, unknown>>(
      `/tenants/${encodeURIComponent(tenant)}/integrations/1099/iris`,
      { method: "POST", body: payload, query },
    ),
  createPaymentLink: (tenant: string, payload: Record<string, unknown>) =>
    apiRequest<Record<string, unknown>>(
      `/tenants/${encodeURIComponent(tenant)}/integrations/payments/link`,
      { method: "POST", body: payload },
    ),

  // Migrations (Real `/migrations/quickbooks` & `/migrations/sap`)
  migrateQuickbooks: (tenant: string, payload: Record<string, unknown>) =>
    apiRequest<Record<string, unknown>>(
      `/tenants/${encodeURIComponent(tenant)}/migrations/quickbooks`,
      { method: "POST", body: payload },
    ),
  migrateSap: (tenant: string, payload: Record<string, unknown>) =>
    apiRequest<Record<string, unknown>>(
      `/tenants/${encodeURIComponent(tenant)}/migrations/sap`,
      { method: "POST", body: payload },
    ),

  // Production HANA SQL Full-Copy Sandbox (`/api/v2/tenants/{tenant}/hana/*`)
  hanaImport: (tenant: string, payload: HanaImportRequest) =>
    apiRequest<Record<string, unknown>>(`/tenants/${encodeURIComponent(tenant)}/hana/import`, {
      method: "POST",
      body: payload,
    }),
  getHanaCoverage: (tenant: string) =>
    apiRequest<HanaCoverageResponse>(`/tenants/${encodeURIComponent(tenant)}/hana/coverage`),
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
  resetHanaSnapshot: (tenant: string) =>
    apiRequest<Record<string, unknown>>(
      `/tenants/${encodeURIComponent(tenant)}/hana/reset-snapshot`,
      { method: "POST" },
    ),

  // Offline Queue Flush Sender
  deliverOfflineMutation: async (item: OfflineQueuedMutation): Promise<void> => {
    await apiRequest(item.endpoint, {
      method: "POST",
      body: item.payload,
      headers: { "Idempotency-Key": item.id },
    });
    if (item.attachment) {
      await apiRequest(
        `/tenants/${encodeURIComponent(item.tenant)}/books/op/books.receipts.ingest`,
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
  },
};
