/**
 * Transport and LAN trust policy for Bomcad Android.
 * Mirrors `mobile/ios/Packages/BomcadMobileCore/.../ServerURLPolicy.swift`:
 *   - `https://...` (including E2EE paired relay `https://bomcad.com/remote`)
 *   - Local loopback (`http://localhost`, `http://127.0.0.1`, `http://10.0.2.2`, `http://[::1]`)
 *   - Private LAN / mDNS HTTP (`http://192.168.x.x:3480`, `http://10.x.x.x:3480`,
 *     `http://172.16-31.x.x:3480`, `http://*.local:3480`) gated behind explicit user
 *     trust confirmation AND bearer token authentication.
 *   - Rejects plain public HTTP, `0.0.0.0`, embedded credentials, query/fragment URLs, and unsafe schemes.
 */

export type ServerTransportClass = "trustedHTTPS" | "localLoopback" | "localNetworkHTTP";

export interface ValidatedServerURL {
  baseURL: string;
  origin: string;
  scheme: "https" | "http";
  host: string;
  port: number;
  basePath: string;
  transportClass: ServerTransportClass;
  requiresExplicitLANTrust: boolean;
  isPairedRelay: boolean;
}

export class ServerPolicyError extends Error {
  readonly code: string;

  constructor(code: string, message: string) {
    super(message);
    this.name = "ServerPolicyError";
    this.code = code;
  }
}

export const PAIRED_RELAY_URL = "https://bomcad.com/remote";

function stripBrackets(host: string): string {
  const cleaned = host.trim().toLowerCase();
  if (cleaned.startsWith("[") && cleaned.endsWith("]")) {
    return cleaned.slice(1, -1);
  }
  return cleaned;
}

function parseIPv4Octets(host: string): number[] | null {
  const parts = host.split(".");
  if (parts.length !== 4) return null;
  const octets: number[] = [];
  for (const part of parts) {
    if (!/^\d{1,3}$/.test(part)) return null;
    const val = Number(part);
    if (!Number.isInteger(val) || val < 0 || val > 255) return null;
    octets.push(val);
  }
  return octets;
}

export function isLoopbackHost(host: string): boolean {
  const normalized = stripBrackets(host);
  return (
    normalized === "localhost" ||
    normalized === "127.0.0.1" ||
    normalized === "10.0.2.2" ||
    normalized === "::1" ||
    normalized === "0:0:0:0:0:0:0:1"
  );
}

export function isLocalNetworkHost(host: string): boolean {
  const normalized = stripBrackets(host);
  if (!normalized || isLoopbackHost(normalized)) return false;

  const octets = parseIPv4Octets(normalized);
  if (octets) {
    if (
      (octets[0] === 0 && octets[1] === 0 && octets[2] === 0 && octets[3] === 0) ||
      (octets[0] === 255 && octets[1] === 255 && octets[2] === 255 && octets[3] === 255)
    ) {
      return false;
    }
    if (octets[0] === 10) return true; // 10.0.0.0/8
    if (octets[0] === 172 && octets[1] >= 16 && octets[1] <= 31) return true; // 172.16.0.0/12
    if (octets[0] === 192 && octets[1] === 168) return true; // 192.168.0.0/16
    if (octets[0] === 169 && octets[1] === 254) return true; // 169.254.0.0/16
    if (octets[0] === 100 && octets[1] >= 64 && octets[1] <= 127) return true; // 100.64.0.0/10
    return false;
  }

  if (normalized.includes(":")) {
    const first = normalized.split(":", 1)[0];
    const value = Number.parseInt(first, 16);
    if (!Number.isNaN(value)) {
      if ((value & 0xfe00) === 0xfc00) return true; // fc00::/7 ULA
      if ((value & 0xffc0) === 0xfe80) return true; // fe80::/10 link-local
    }
    return false;
  }

  const trimmedDot = normalized.endsWith(".") ? normalized.slice(0, -1) : normalized;
  for (const suffix of [".local", ".lan", ".home.arpa"]) {
    if (trimmedDot.endsWith(suffix)) {
      const prefix = trimmedDot.slice(0, -suffix.length);
      if (prefix.length > 0 && !prefix.startsWith(".") && !prefix.endsWith(".") && !prefix.includes("..")) {
        return true;
      }
    }
  }
  return false;
}

export function validateServerURL(rawInput: string): ValidatedServerURL {
  const trimmed = rawInput.trim();
  if (!trimmed) {
    throw new ServerPolicyError("EMPTY", "Enter a Bomcad server URL.");
  }
  if (/\s/.test(trimmed)) {
    throw new ServerPolicyError("INVALID_URL", "Server URL must not contain whitespace.");
  }

  let parsed: URL;
  try {
    parsed = new URL(trimmed);
  } catch {
    throw new ServerPolicyError("INVALID_URL", "Enter a valid https:// or local LAN http:// server URL.");
  }

  const scheme = parsed.protocol.replace(/:$/, "").toLowerCase();
  if (scheme !== "https" && scheme !== "http") {
    throw new ServerPolicyError("UNSUPPORTED_SCHEME", `Unsupported URL scheme '${scheme}'.`);
  }
  if (parsed.username || parsed.password) {
    throw new ServerPolicyError("EMBEDDED_CREDENTIALS", "Do not embed credentials in the server URL.");
  }
  if (parsed.search || parsed.hash) {
    throw new ServerPolicyError("QUERY_OR_FRAGMENT", "Enter the base server URL without query or fragment.");
  }
  if (!parsed.hostname) {
    throw new ServerPolicyError("MISSING_HOST", "The server URL must include a hostname.");
  }

  const host = stripBrackets(parsed.hostname);
  let transportClass: ServerTransportClass;
  if (scheme === "https") {
    transportClass = "trustedHTTPS";
  } else if (isLoopbackHost(host)) {
    transportClass = "localLoopback";
  } else if (isLocalNetworkHost(host)) {
    transportClass = "localNetworkHTTP";
  } else {
    throw new ServerPolicyError(
      "INSECURE_PUBLIC_HTTP",
      `Plain HTTP is only allowed for loopback or private LAN/mDNS servers. Use https:// for '${host}'.`,
    );
  }

  const defaultPort = scheme === "https" ? 443 : 80;
  const port = parsed.port ? Number(parsed.port) : defaultPort;
  if (!Number.isInteger(port) || port < 1 || port > 65535) {
    throw new ServerPolicyError("INVALID_PORT", "Port must be between 1 and 65535.");
  }

  let basePath = parsed.pathname.replace(/\/{2,}/g, "/");
  while (basePath.length > 1 && basePath.endsWith("/")) {
    basePath = basePath.slice(0, -1);
  }
  if (basePath === "/") {
    basePath = "";
  }

  const formattedHost = host.includes(":") ? `[${host}]` : host;
  const origin = port === defaultPort ? `${scheme}://${formattedHost}` : `${scheme}://${formattedHost}:${port}`;
  const baseURL = `${origin}${basePath}`;
  const isPairedRelay =
    scheme === "https" &&
    (host === "bomcad.com" || host.endsWith(".bomcad.com")) &&
    (basePath === "/remote" || basePath.startsWith("/remote/"));

  return {
    baseURL,
    origin,
    scheme,
    host,
    port,
    basePath,
    transportClass,
    requiresExplicitLANTrust: transportClass === "localNetworkHTTP",
    isPairedRelay,
  };
}

export function authorizeServerConnection(
  server: ValidatedServerURL,
  options: { lanTrustConfirmed: boolean; bearerToken?: string | null },
): void {
  if (!server.requiresExplicitLANTrust) {
    return;
  }
  if (!options.lanTrustConfirmed) {
    throw new ServerPolicyError(
      "LAN_TRUST_NOT_CONFIRMED",
      `Explicitly confirm that you trust the local network before connecting over plain HTTP to ${server.origin}.`,
    );
  }
  if (!options.bearerToken || !options.bearerToken.trim()) {
    throw new ServerPolicyError(
      "LAN_AUTH_TOKEN_REQUIRED",
      `An authentication token is required when connecting to local LAN server ${server.origin}.`,
    );
  }
}
