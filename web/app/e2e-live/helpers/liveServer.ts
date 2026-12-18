/**
 * Real Live-Server Playwright Harness (`bomcad serve`)
 *
 * Spawns a compiled `bomcad` binary (`../../target/debug/bomcad` or `../../target/release/bomcad`,
 * built via `cargo build -p bomcad --offline` per C16) against an isolated temporary workspace
 * directory on a free ephemeral loopback port, waits for `/api/status`, registers & logs in a
 * real authenticated owner session, and provides clean teardown + strict network/UI auditing.
 */

import { spawn, type ChildProcess } from "node:child_process";
import fs from "node:fs";
import fsp from "node:fs/promises";
import net from "node:net";
import os from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { expect, type Page } from "@playwright/test";
import type { BusinessProfile } from "../../src/types/domain";

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const WEB_APP_DIR = path.resolve(__dirname, "../..");
const REPO_ROOT = path.resolve(WEB_APP_DIR, "../..");
const SCREENSHOTS_DIR = path.join(WEB_APP_DIR, "test-results", "live-screenshots");

export interface LiveTenantCreateInput {
  slug: string;
  legal_name: string;
  company_code?: string;
  business_profile: BusinessProfile;
  currency?: string;
  fiscal_year_start_month?: number;
  country_iso2?: string;
}

export interface LiveServerOptions {
  /** Override path to the compiled `bomcad` binary. */
  binaryPath?: string;
  /** Additional environment variables for `bomcad serve` (e.g. `BOMCAD_HANA_EXTERNAL_PATHS`). */
  env?: Record<string, string>;
  /** Initial owner account email (default `owner@bomcad-live.test`). */
  ownerEmail?: string;
  /** Initial owner account display name (default `Live E2E Owner`). */
  ownerDisplayName?: string;
  /** Initial owner password (default `BomcadLiveE2E!2026`). */
  ownerPassword?: string;
  /** Startup health timeout in ms (default 25_000). */
  startupTimeoutMs?: number;
}

export interface LiveBomcadServer {
  readonly port: number;
  readonly url: string;
  readonly apiBase: string;
  readonly workspaceDir: string;
  readonly binaryPath: string;
  readonly ownerEmail: string;
  readonly ownerPassword: string;
  readonly sessionCookieName: string;
  readonly sessionCookieValue: string;
  readonly cookieHeader: string;
  /** Performs an authenticated JSON request to `/api/*` and unwraps `{ ok: true, data }`. */
  apiFetch<T = Record<string, unknown>>(
    apiPath: string,
    init?: {
      method?: "GET" | "POST" | "PUT" | "PATCH" | "DELETE";
      body?: unknown;
      headers?: Record<string, string>;
    },
  ): Promise<T>;
  /** Provisions a fresh isolated tenant vault via `POST /api/tenants`. */
  createTenant(input: LiveTenantCreateInput): Promise<{
    slug: string;
    coa_accounts_seeded: number;
    health: Record<string, unknown>;
  }>;
  /**
   * Injects the real HttpOnly session cookie into the Playwright browser context, navigates to
   * `server.url`, and waits for the live authenticated workspace shell to mount.
   */
  authenticatePage(page: Page, initialHash?: string, landing?: "company" | "welcome"): Promise<void>;
  /** Gracefully stops `bomcad serve` and deletes the temporary workspace directory. */
  stop(): Promise<void>;
}

export interface LiveAuditOptions {
  /** Explicitly allow specific expected error responses (e.g. fail-closed `422` CoC checks). */
  allowHttpStatuses?: Array<{ urlPattern: RegExp; status: number }>;
  /** Set `true` if a test intentionally triggers a console error. */
  allowConsoleErrors?: boolean;
}

export interface LivePageAuditor {
  readonly pageErrors: string[];
  readonly consoleErrors: string[];
  readonly failedRequests: Array<{ url: string; method: string; status: number }>;
  /** Asserts zero uncaught page errors, console errors, unexpected >=400 HTTP statuses, literal backticks, or forbidden AI copy. */
  assertClean(page: Page): Promise<void>;
}

/**
 * Resolves the compiled `bomcad` binary (`BOMCAD_BIN`, `target/debug/bomcad`, or `target/release/bomcad`).
 */
export function resolveBomcadBinary(explicitPath?: string): string {
  const candidates = [
    explicitPath,
    process.env.BOMCAD_BIN,
    path.join(REPO_ROOT, "target", "debug", "bomcad"),
    path.join(REPO_ROOT, "target", "release", "bomcad"),
  ].filter((p): p is string => Boolean(p && p.trim().length > 0));

  for (const candidate of candidates) {
    if (fs.existsSync(candidate) && fs.statSync(candidate).isFile()) {
      return candidate;
    }
  }

  throw new Error(
    `Compiled 'bomcad' binary not found (checked: ${candidates.join(", ")}). ` +
      `Build it first with: export PATH="/opt/homebrew/opt/rustup/bin:$PATH" && cargo build -p bomcad --offline`,
  );
}

async function allocateFreePort(): Promise<number> {
  return await new Promise<number>((resolve, reject) => {
    const srv = net.createServer();
    srv.unref();
    srv.on("error", reject);
    srv.listen(0, "127.0.0.1", () => {
      const addr = srv.address();
      if (!addr || typeof addr === "string") {
        srv.close(() => reject(new Error("Failed to resolve ephemeral port")));
        return;
      }
      const { port } = addr;
      srv.close((err) => {
        if (err) reject(err);
        else resolve(port);
      });
    });
  });
}

async function waitForHealth(
  url: string,
  child: ChildProcess,
  getLogs: () => string,
  timeoutMs: number,
): Promise<void> {
  const deadline = Date.now() + timeoutMs;
  let lastError = "health check did not complete";

  while (Date.now() < deadline) {
    if (child.exitCode !== null) {
      throw new Error(
        `bomcad serve exited prematurely with code ${child.exitCode}.\nLogs:\n${getLogs()}`,
      );
    }
    try {
      const res = await fetch(`${url}/api/status`, {
        headers: { Accept: "application/json" },
      });
      if (res.ok) {
        const json = (await res.json()) as { ok?: boolean; data?: { status?: string } };
        if (json?.ok === true && json?.data?.status === "ok") {
          return;
        }
      }
      lastError = `HTTP ${res.status}`;
    } catch (err) {
      lastError = err instanceof Error ? err.message : String(err);
    }
    await new Promise((r) => setTimeout(r, 150));
  }

  throw new Error(
    `Timed out waiting for ${url}/api/status after ${timeoutMs}ms (last error: ${lastError}).\nLogs:\n${getLogs()}`,
  );
}

function parseSetCookiePair(setCookieHeader: string | null): { name: string; value: string } {
  if (!setCookieHeader) {
    throw new Error("Login response did not include a Set-Cookie header");
  }
  const firstSegment = setCookieHeader.split(";")[0]?.trim() ?? "";
  const eqIdx = firstSegment.indexOf("=");
  if (eqIdx <= 0) {
    throw new Error(`Malformed Set-Cookie header: ${setCookieHeader}`);
  }
  return {
    name: firstSegment.slice(0, eqIdx).trim(),
    value: firstSegment.slice(eqIdx + 1).trim(),
  };
}

/**
 * Starts a fresh isolated `bomcad serve` instance backed by a temp workspace directory and
 * authenticates an owner session via `/api/auth/register` + `/api/auth/login`.
 */
export async function startLiveBomcadServer(
  options: LiveServerOptions = {},
): Promise<LiveBomcadServer> {
  const binaryPath = resolveBomcadBinary(options.binaryPath);
  const bundle = process.env.BOMCAD_TEST_WEB;
  if (!bundle) {
    throw new Error("Run the live walks with --config=playwright.live.config.ts, which builds the web app as it is now.");
  }
  const webDir = bundle === "embedded" ? undefined : path.resolve(bundle);
  if (webDir && !fs.existsSync(path.join(webDir, "index.html"))) {
    throw new Error(`BOMCAD_TEST_WEB names ${webDir}, which holds no built web app.`);
  }

  const workspaceDir = await fsp.mkdtemp(path.join(os.tmpdir(), "bomcad-live-e2e-"));
  const port = await allocateFreePort();
  const url = `http://127.0.0.1:${port}`;
  const apiBase = `${url}/api`;

  const logs: string[] = [];
  const child = spawn(
    binaryPath,
    [
      "serve",
      "--workspace",
      workspaceDir,
      "--host",
      "127.0.0.1",
      "--port",
      String(port),
      ...(webDir ? ["--web-dir", webDir] : []),
    ],
    {
      cwd: workspaceDir,
      env: {
        ...process.env,
        ...(options.env ?? {}),
      },
      stdio: ["ignore", "pipe", "pipe"],
    },
  );

  const captureLog = (prefix: string, chunk: Buffer) => {
    const text = chunk.toString("utf8");
    logs.push(`${prefix}${text}`);
    if (logs.length > 200) logs.shift();
  };
  child.stdout?.on("data", (d: Buffer) => captureLog("[stdout] ", d));
  child.stderr?.on("data", (d: Buffer) => captureLog("[stderr] ", d));

  const stop = async () => {
    if (child.exitCode === null && !child.killed) {
      child.kill("SIGTERM");
      await new Promise<void>((resolve) => {
        const timer = setTimeout(() => {
          if (child.exitCode === null) {
            child.kill("SIGKILL");
          }
          resolve();
        }, 4_000);
        child.once("exit", () => {
          clearTimeout(timer);
          resolve();
        });
      });
    }
    await fsp.rm(workspaceDir, { recursive: true, force: true }).catch(() => {});
  };

  try {
    await waitForHealth(url, child, () => logs.join(""), options.startupTimeoutMs ?? 25_000);

    const ownerEmail = options.ownerEmail ?? "owner@bomcad-live.test";
    const ownerDisplayName = options.ownerDisplayName ?? "Live E2E Owner";
    const ownerPassword = options.ownerPassword ?? "BomcadLiveE2E!2026";

    // Register real human owner account via `/api/auth/register`.
    const regRes = await fetch(`${apiBase}/auth/register`, {
      method: "POST",
      headers: { "Content-Type": "application/json", Accept: "application/json" },
      body: JSON.stringify({
        email: ownerEmail,
        display_name: ownerDisplayName,
        password: ownerPassword,
      }),
    });
    if (!regRes.ok && regRes.status !== 409) {
      const bodyText = await regRes.text();
      throw new Error(`POST /api/auth/register failed (${regRes.status}): ${bodyText}`);
    }

    // Sign in via `/api/auth/login` to acquire real HttpOnly session cookie.
    const loginRes = await fetch(`${apiBase}/auth/login`, {
      method: "POST",
      headers: { "Content-Type": "application/json", Accept: "application/json" },
      body: JSON.stringify({
        email: ownerEmail,
        password: ownerPassword,
      }),
    });
    if (!loginRes.ok) {
      const bodyText = await loginRes.text();
      throw new Error(`POST /api/auth/login failed (${loginRes.status}): ${bodyText}`);
    }

    const { name: sessionCookieName, value: sessionCookieValue } = parseSetCookiePair(
      loginRes.headers.get("set-cookie"),
    );
    const cookieHeader = `${sessionCookieName}=${sessionCookieValue}`;

    const apiFetch = async <T = Record<string, unknown>>(
      apiPath: string,
      init?: {
        method?: "GET" | "POST" | "PUT" | "PATCH" | "DELETE";
        body?: unknown;
        headers?: Record<string, string>;
      },
    ): Promise<T> => {
      const normalized = apiPath.startsWith("/") ? apiPath : `/${apiPath}`;
      const headers: Record<string, string> = {
        Accept: "application/json",
        Cookie: cookieHeader,
        ...(init?.body !== undefined ? { "Content-Type": "application/json" } : {}),
        ...(init?.headers ?? {}),
      };
      const res = await fetch(`${apiBase}${normalized}`, {
        method: init?.method ?? "GET",
        headers,
        body: init?.body !== undefined ? JSON.stringify(init.body) : undefined,
      });
      const text = await res.text();
      let parsed: unknown = null;
      try {
        parsed = text ? JSON.parse(text) : null;
      } catch {
        parsed = text;
      }
      if (!res.ok) {
        throw new Error(`Live API ${init?.method ?? "GET"} ${normalized} failed (${res.status}): ${text}`);
      }
      if (parsed && typeof parsed === "object" && "ok" in parsed) {
        const env = parsed as { ok: boolean; data?: T; error?: { code?: string; message?: string } };
        if (!env.ok) {
          throw new Error(
            `Live API ${normalized} returned ok=false: ${env.error?.code ?? "ERR"} ${env.error?.message ?? ""}`,
          );
        }
        return env.data as T;
      }
      return parsed as T;
    };

    const createTenant = async (input: LiveTenantCreateInput) => {
      return await apiFetch<{
        slug: string;
        coa_accounts_seeded: number;
        health: Record<string, unknown>;
      }>("/tenants", {
        method: "POST",
        body: {
          slug: input.slug,
          legal_name: input.legal_name,
          company_code: input.company_code ?? "US01",
          business_profile: input.business_profile,
          currency: input.currency ?? "USD",
          fiscal_year_start_month: input.fiscal_year_start_month ?? 1,
          country_iso2: input.country_iso2 ?? "US",
        },
      });
    };

    const authenticatePage = async (page: Page, initialHash?: string, landing: "company" | "welcome" = "company") => {
      await page.context().addCookies([
        {
          name: sessionCookieName,
          value: sessionCookieValue,
          url,
          httpOnly: true,
          sameSite: "Lax",
        },
      ]);
      const target = initialHash
        ? `${url}/${initialHash.startsWith("#") ? initialHash : `#${initialHash}`}`
        : url;
      await page.goto(target, { waitUntil: "domcontentloaded" });
      await expect(landing === "welcome" ? page.getByTestId("welcome-onboarding-view") :
        page.getByRole("combobox", { name: "Company scope selector" })).toBeVisible();
    };

    return {
      port,
      url,
      apiBase,
      workspaceDir,
      binaryPath,
      ownerEmail,
      ownerPassword,
      sessionCookieName,
      sessionCookieValue,
      cookieHeader,
      apiFetch,
      createTenant,
      authenticatePage,
      stop,
    };
  } catch (err) {
    await stop();
    throw err;
  }
}

/**
 * Attaches a strict runtime auditor to a Playwright page, failing tests on any uncaught
 * pageerror, console.error, unexpected HTTP >= 400 response, literal backtick in visible DOM,
 * or forbidden AI-crutch copy.
 */
export function attachLiveAuditor(
  page: Page,
  options: LiveAuditOptions = {},
): LivePageAuditor {
  const pageErrors: string[] = [];
  const consoleErrors: string[] = [];
  const failedRequests: Array<{ url: string; method: string; status: number }> = [];

  page.on("pageerror", (err) => {
    pageErrors.push(err.message);
  });

  page.on("console", (msg) => {
    if (msg.type() === "error") {
      const text = msg.text();
      const statusMatch = text.match(/Failed to load resource: the server responded with a status of (\d{3})/);
      if (statusMatch) {
        const statusCode = Number(statusMatch[1]);
        const isAllowedStatus = (options.allowHttpStatuses ?? []).some(
          (rule) => rule.status === statusCode,
        );
        if (isAllowedStatus) return;
      }
      consoleErrors.push(text);
    }
  });

  page.on("response", (res) => {
    const status = res.status();
    if (status < 400) return;
    const reqUrl = res.url();
    const allowed = (options.allowHttpStatuses ?? []).some(
      (rule) => rule.status === status && rule.urlPattern.test(reqUrl),
    );
    if (!allowed) {
      failedRequests.push({
        url: reqUrl,
        method: res.request().method(),
        status,
      });
    }
  });

  return {
    pageErrors,
    consoleErrors,
    failedRequests,
    async assertClean(targetPage: Page) {
      expect(pageErrors, `Uncaught page errors: ${pageErrors.join("; ")}`).toEqual([]);
      if (!options.allowConsoleErrors) {
        expect(consoleErrors, `Console errors: ${consoleErrors.join("; ")}`).toEqual([]);
      }
      expect(
        failedRequests,
        `Unexpected HTTP >= 400 responses: ${JSON.stringify(failedRequests)}`,
      ).toEqual([]);

      const bodyText = await targetPage.evaluate(() => document.body.innerText ?? "");
      expect(bodyText, "Visible DOM must never contain literal backticks").not.toContain("`");
      expect(bodyText).not.toMatch(/Ask your agent/i);
      expect(bodyText).not.toMatch(/Copy Pick/i);
      expect(bodyText).not.toMatch(/Revision requests/i);
    },
  };
}

/**
 * Captures a full-page visual proof screenshot into `web/app/test-results/live-screenshots/`.
 */
export async function captureVisualProof(
  page: Page,
  slug: string,
  step: string,
): Promise<string> {
  await fsp.mkdir(SCREENSHOTS_DIR, { recursive: true });
  const safeSlug = slug.replace(/[^a-z0-9-_]/gi, "-").toLowerCase();
  const safeStep = step.replace(/[^a-z0-9-_]/gi, "-").toLowerCase();
  const outPath = path.join(SCREENSHOTS_DIR, `${safeSlug}-${safeStep}.png`);
  await page.screenshot({ path: outPath, fullPage: true });
  return outPath;
}
