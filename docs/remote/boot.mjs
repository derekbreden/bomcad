// Bomcad Remote Access — Static PWA Bootstrapper & E2EE Tunnel Client
// Holds zero Bomcad UI or project logic: pairs, establishes P-256 + AES-256-GCM
// tunnel, authenticates, and loads the live remote UI directly from your Mac.

import {
  b64uDecode,
  performClientHandshake,
  validateUncompressedP256PublicKey,
} from "./crypto.mjs";

const STORAGE_KEY = "bomcad.remote.session.v1";
const DEFAULT_RELAY_URL = "wss://relay.bomcad.com";
const HOST_ID_RE = /^[A-Za-z0-9_-]{16,64}$/;
const PAIR_SECRET_RE = /^bcr_p_[A-Za-z0-9_-]{16,128}$/;

const FRAME_JSON = 0x01;
const FRAME_CHUNK = 0x02;
const CLOSE_REVOKED = 4001;
const CLOSE_LAPTOP_OFFLINE = 4004;
const HANDSHAKE_TIMEOUT_MS = 15_000;
const BACKOFF_STEPS_MS = [1000, 2000, 4000, 8000, 15000, 30000];

const enc = new TextEncoder();
const dec = new TextDecoder();

// Everything a person can read about a connection that went wrong. The codes carried beside these
// sentences say what happened to the program; the sentences say it to the person.
const SAYS = {
  pasteLink: "Paste the pairing link from Settings › Remote in Bomcad on your Mac.",
  brokenLink: "This isn't a whole pairing link. Copy it again from Settings › Remote on your Mac.",
  badRelay: "The relay address in this pairing link isn't valid.",
  noRelay: "Couldn't reach the relay. Check this device's internet connection.",
  closedEarly: "The connection to your Mac closed before it was secured.",
  noAnswer: "Your Mac didn't answer.",
  unreadable: "A message from your Mac couldn't be read, so the connection was closed.",
  unverified: "A message from your Mac couldn't be verified, so the connection was closed.",
  damaged: "A file from your Mac arrived damaged.",
  noConnect: "Couldn't connect to your Mac.",
  interrupted: "The connection to your Mac was interrupted.",
  offline: "Your Mac is offline.",
  notConnected: "Not connected to your Mac.",
  revoked: "Access was revoked on your Mac.",
};

export function parsePairingInput(raw) {
  if (typeof raw !== "string") {
    throw new Error(SAYS.pasteLink);
  }
  const trimmed = raw.trim();
  if (!trimmed) {
    throw new Error(SAYS.pasteLink);
  }

  let frag = trimmed;
  const hashIdx = trimmed.indexOf("#");
  if (hashIdx >= 0) {
    frag = trimmed.slice(hashIdx + 1);
  } else if (trimmed.startsWith("?")) {
    frag = trimmed.slice(1);
  }

  const params = new URLSearchParams(frag);
  const hostId = params.get("h") || "";
  const hostPk = params.get("pk") || "";
  const secret = params.get("p") || "";
  const relayRaw = params.get("r");

  if (!HOST_ID_RE.test(hostId)) {
    throw new Error(SAYS.brokenLink);
  }

  try {
    validateUncompressedP256PublicKey(b64uDecode(hostPk));
  } catch {
    throw new Error(SAYS.brokenLink);
  }

  if (!PAIR_SECRET_RE.test(secret)) {
    throw new Error(SAYS.brokenLink);
  }

  let relayUrl = DEFAULT_RELAY_URL;
  if (relayRaw) {
    let parsed;
    try {
      parsed = new URL(relayRaw);
    } catch {
      throw new Error(SAYS.badRelay);
    }
    if (parsed.protocol !== "wss:" && parsed.protocol !== "ws:") {
      throw new Error(SAYS.badRelay);
    }
    relayUrl = parsed.toString().replace(/\/+$/, "");
  }

  return { hostId, hostPk, secret, relayUrl };
}

export function detectDeviceInfo() {
  const nav = globalThis.navigator || {};
  const ua = nav.userAgent || "";
  const navPlatform = nav.platform || "";
  const maxTouch = nav.maxTouchPoints || 0;

  let platform = "Unknown";
  if (/iPad/i.test(ua) || (navPlatform === "MacIntel" && maxTouch > 1)) {
    platform = "iPadOS";
  } else if (/iPhone|iPod/i.test(ua)) {
    platform = "iOS";
  } else if (/Android/i.test(ua)) {
    platform = "Android";
  } else if (/Macintosh|Mac OS X/i.test(ua)) {
    platform = "macOS";
  } else if (/Windows/i.test(ua)) {
    platform = "Windows";
  } else if (/Linux/i.test(ua)) {
    platform = "Linux";
  }

  let browser = "Browser";
  if (/Edg|EdgiOS|EdgA/i.test(ua)) {
    browser = "Edge";
  } else if (/FxiOS|Firefox/i.test(ua)) {
    browser = "Firefox";
  } else if (/CriOS|Chrome/i.test(ua) && !/OPR|Opera/i.test(ua)) {
    browser = "Chrome";
  } else if (/Safari/i.test(ua)) {
    browser = "Safari";
  }

  const isIOS = platform === "iOS" || platform === "iPadOS";
  return { platform, browser, isIOS };
}

function isStandaloneMode() {
  if (typeof window === "undefined") return false;
  return Boolean(
    window.matchMedia?.("(display-mode: standalone)").matches ||
      window.navigator?.standalone === true,
  );
}

function loadSavedSession() {
  try {
    const raw = localStorage.getItem(STORAGE_KEY);
    if (!raw) return null;
    const parsed = JSON.parse(raw);
    if (
      !parsed ||
      typeof parsed.hostId !== "string" ||
      typeof parsed.hostPk !== "string" ||
      typeof parsed.deviceId !== "string" ||
      typeof parsed.deviceToken !== "string"
    ) {
      return null;
    }
    return {
      hostId: parsed.hostId,
      hostPk: parsed.hostPk,
      relayUrl: (parsed.relayUrl || DEFAULT_RELAY_URL).replace(/\/+$/, ""),
      deviceId: parsed.deviceId,
      deviceToken: parsed.deviceToken,
      label: parsed.label || "",
      prefix: parsed.prefix || "",
      hostName: parsed.hostName || "",
      appVersion: parsed.appVersion || "",
    };
  } catch {
    return null;
  }
}

function saveSession(session) {
  try {
    localStorage.setItem(STORAGE_KEY, JSON.stringify(session));
  } catch {
    // Private browsing or storage unavailable.
  }
}

function clearSavedSession() {
  try {
    localStorage.removeItem(STORAGE_KEY);
  } catch {
    // Ignore storage errors.
  }
}

async function gunzip(bytes) {
  const ds = new DecompressionStream("gzip");
  const writer = ds.writable.getWriter();
  writer.write(bytes);
  writer.close();
  const reader = ds.readable.getReader();
  const chunks = [];
  let total = 0;
  while (true) {
    const { done, value } = await reader.read();
    if (done) break;
    chunks.push(value);
    total += value.byteLength;
  }
  const out = new Uint8Array(total);
  let offset = 0;
  for (const chunk of chunks) {
    out.set(chunk, offset);
    offset += chunk.byteLength;
  }
  return out;
}

function makeError(code, message) {
  const err = new Error(message || code);
  err.code = code;
  return err;
}

export class BomcadTunnel {
  constructor(callbacks = {}) {
    this._callbacks = callbacks;
    this._ws = null;
    this._channel = null;
    this._authenticated = false;
    this._generation = 0;
    this._nextReqId = 1;
    this._pendingRpc = new Map();
    this._activeStreams = new Map();
    this._sendChain = Promise.resolve();
    this._recvChain = Promise.resolve();
    this._eventListeners = new Set();
    this._statusListeners = new Set();
    this._reconnectTimer = null;
    this._backoffIndex = 0;
    this._state = "idle";
    this._pendingPair = null;
    this._session = loadSavedSession();
    this._deviceInfo = detectDeviceInfo();
  }

  get savedSession() {
    return this._session;
  }

  get pendingPair() {
    return this._pendingPair;
  }

  get status() {
    return this._state;
  }

  onEvent(fn) {
    this._eventListeners.add(fn);
    return () => this._eventListeners.delete(fn);
  }

  onStatus(fn) {
    this._statusListeners.add(fn);
    return () => this._statusListeners.delete(fn);
  }

  _emitStatus(state, reason) {
    this._state = state;
    const payload = reason !== undefined ? { state, reason } : { state };
    for (const fn of this._statusListeners) {
      try {
        fn(payload);
      } catch {
        // Keep other listeners running.
      }
    }
    this._callbacks.onStatus?.(payload);
  }

  _emitEvent(ev) {
    for (const fn of this._eventListeners) {
      try {
        fn(ev);
      } catch {
        // Keep other listeners running.
      }
    }
  }

  startPairing(pairConfig) {
    this._clearReconnectTimer();
    this._closeSocket();
    this._pendingPair = pairConfig;
    this._backoffIndex = 0;
    this._connect();
  }

  startSavedSession() {
    this._session = loadSavedSession();
    if (!this._session) return false;
    this._pendingPair = null;
    this._backoffIndex = 0;
    this._connect();
    return true;
  }

  reconnect() {
    if (!this._pendingPair && !this._session) return;
    this._clearReconnectTimer();
    this._backoffIndex = 0;
    this._closeSocket();
    this._connect();
  }

  cancelPairing() {
    this._clearReconnectTimer();
    this._generation += 1;
    this._closeSocket();
    this._pendingPair = null;
    this._callbacks.onUnpaired?.();
  }

  unpair() {
    this._clearReconnectTimer();
    this._generation += 1;
    this._closeSocket();
    this._pendingPair = null;
    this._session = null;
    clearSavedSession();
    this._callbacks.onUnpaired?.();
  }

  _clearReconnectTimer() {
    if (this._reconnectTimer !== null) {
      clearTimeout(this._reconnectTimer);
      this._reconnectTimer = null;
    }
  }

  _failAllInFlight(reason = SAYS.interrupted) {
    const err = makeError("disconnected", reason);
    for (const entry of this._pendingRpc.values()) entry.reject(err);
    this._pendingRpc.clear();
    for (const stream of this._activeStreams.values()) stream.reject(err);
    this._activeStreams.clear();
  }

  _closeSocket(code = 1000, reason = "") {
    const ws = this._ws;
    this._ws = null;
    this._channel = null;
    this._authenticated = false;
    this._failAllInFlight(SAYS.interrupted);
    if (ws) {
      ws.onopen = null;
      ws.onmessage = null;
      ws.onclose = null;
      ws.onerror = null;
      try {
        if (ws.readyState === WebSocket.OPEN || ws.readyState === WebSocket.CONNECTING) {
          ws.close(code, reason);
        }
      } catch {
        // Ignore already-closed sockets.
      }
    }
  }

  _scheduleReconnect() {
    this._clearReconnectTimer();
    if (!this._pendingPair && !this._session) return;
    const base = BACKOFF_STEPS_MS[Math.min(this._backoffIndex, BACKOFF_STEPS_MS.length - 1)];
    this._backoffIndex = Math.min(this._backoffIndex + 1, BACKOFF_STEPS_MS.length - 1);
    const jitter = Math.round(base * (0.85 + Math.random() * 0.3));
    this._reconnectTimer = setTimeout(() => {
      this._reconnectTimer = null;
      this._connect();
    }, jitter);
  }

  async _connect() {
    const target = this._pendingPair || this._session;
    if (!target) return;

    this._clearReconnectTimer();
    this._closeSocket();
    const gen = ++this._generation;
    this._nextReqId = 1;
    this._sendChain = Promise.resolve();
    this._recvChain = Promise.resolve();

    this._emitStatus("reconnecting");
    this._callbacks.onPhase?.(
      this._pendingPair ? "pairing" : "connecting",
      target.hostName || this._session?.hostName || "",
    );

    const wsUrl = `${target.relayUrl.replace(/\/+$/, "")}/v1/client/${encodeURIComponent(target.hostId)}`;

    let ws;
    try {
      ws = new WebSocket(wsUrl);
      ws.binaryType = "arraybuffer";
    } catch (err) {
      if (gen !== this._generation) return;
      this._emitStatus("offline", SAYS.noRelay);
      this._scheduleReconnect();
      return;
    }

    this._ws = ws;

    let handshakeResolve = null;
    let handshakeReject = null;
    let handshakeReadyResolve = null;
    const handshakeReady = new Promise((resolve) => {
      handshakeReadyResolve = resolve;
    });
    let handshakeActive = true;
    let closedEarly = false;

    const failHandshake = (err) => {
      if (handshakeReject) {
        const rej = handshakeReject;
        handshakeResolve = null;
        handshakeReject = null;
        rej(err);
      }
    };

    ws.onmessage = (event) => {
      if (gen !== this._generation) return;
      const data = event.data;

      if (handshakeActive && handshakeResolve) {
        handshakeActive = false;
        const res = handshakeResolve;
        handshakeResolve = null;
        handshakeReject = null;
        res(data);
        return;
      }

      this._recvChain = this._recvChain
        .then(() => handshakeReady)
        .then(() => this._handleEncryptedFrame(gen, ws, data))
        .catch(() => {
          // Handled inside _handleEncryptedFrame.
        });
    };

    ws.onclose = (event) => {
      if (gen !== this._generation) return;
      closedEarly = true;
      failHandshake(makeError(`ws_close_${event.code}`, SAYS.closedEarly));
      this._handleDisconnect(gen, event.code, event.reason);
    };

    ws.onerror = () => {
      // onclose always follows onerror in browsers.
    };

    const opened = await new Promise((resolve) => {
      ws.onopen = () => resolve(true);
      const prevClose = ws.onclose;
      ws.onclose = (ev) => {
        resolve(false);
        prevClose?.(ev);
      };
    });

    if (!opened || gen !== this._generation || closedEarly) return;

    try {
      const { channel } = await performClientHandshake({
        hostId: target.hostId,
        hostPk: target.hostPk,
        exchange: (clientHelloBytes) =>
          new Promise((resolve, reject) => {
            if (closedEarly || gen !== this._generation || ws.readyState !== WebSocket.OPEN) {
              reject(makeError("disconnected", SAYS.closedEarly));
              return;
            }
            const timer = setTimeout(() => {
              failHandshake(makeError("handshake_timeout", SAYS.noAnswer));
            }, HANDSHAKE_TIMEOUT_MS);

            handshakeResolve = (raw) => {
              clearTimeout(timer);
              if (raw instanceof ArrayBuffer) {
                resolve(new Uint8Array(raw));
              } else if (raw instanceof Uint8Array) {
                resolve(raw);
              } else {
                reject(makeError("handshake_failed", SAYS.unreadable));
              }
            };
            handshakeReject = (err) => {
              clearTimeout(timer);
              reject(err);
            };

            try {
              ws.send(clientHelloBytes);
            } catch (err) {
              clearTimeout(timer);
              reject(err);
            }
          }),
      });

      if (gen !== this._generation) return;
      this._channel = channel;
      handshakeReadyResolve();

      // Authenticate inside the E2EE tunnel.
      let authResult;
      if (this._pendingPair) {
        const pair = this._pendingPair;
        authResult = await this._sendRawRequest({
          op: "auth.pair",
          secret: pair.secret,
          device: {
            platform: this._deviceInfo.platform,
            browser: this._deviceInfo.browser,
            label: null,
          },
        });
        if (gen !== this._generation) return;

        this._session = {
          hostId: pair.hostId,
          hostPk: pair.hostPk,
          relayUrl: pair.relayUrl,
          deviceId: authResult.device_id,
          deviceToken: authResult.device_token,
          label: authResult.label || "",
          prefix: authResult.prefix || "",
          hostName: authResult.host_name || "",
          appVersion: authResult.app_version || "",
        };
        this._pendingPair = null;
        saveSession(this._session);
      } else {
        authResult = await this._sendRawRequest({
          op: "auth.session",
          device_id: this._session.deviceId,
          device_token: this._session.deviceToken,
        });
        if (gen !== this._generation) return;

        this._session = {
          ...this._session,
          label: authResult.label ?? this._session.label,
          prefix: authResult.prefix ?? this._session.prefix,
          hostName: authResult.host_name ?? this._session.hostName,
          appVersion: authResult.app_version ?? this._session.appVersion,
        };
        saveSession(this._session);
      }

      this._authenticated = true;
      this._backoffIndex = 0;

      await this._callbacks.onAuthenticated?.(this._session);
      if (gen !== this._generation) return;

      this._emitStatus("connected");
    } catch (err) {
      if (gen !== this._generation) return;

      const code = err?.code || "";

      if (code === "revoked" || code === "unauthorized") {
        this._handleRevoked(err.message || SAYS.revoked);
        return;
      }

      if (code === "invalid_secret" || code === "expired" || code === "already_used") {
        this._pendingPair = null;
        this._clearReconnectTimer();
        this._closeSocket(1000, code);
        this._callbacks.onFatalError?.(code, err.message);
        return;
      }

      if (code === "host_proof_invalid") {
        this._clearReconnectTimer();
        this._closeSocket(1008, "host_proof_invalid");
        if (this._pendingPair) this._pendingPair = null;
        this._callbacks.onFatalError?.("host_proof_invalid", err.message);
        return;
      }

      // If closed during handshake, onclose already handled offline/revoked transitions.
      if (!closedEarly) {
        this._closeSocket(1011, "handshake_error");
        this._emitStatus("offline", SAYS.noConnect);
        this._scheduleReconnect();
      }
    }
  }

  _handleDisconnect(gen, code, reason) {
    if (gen !== this._generation) return;
    this._ws = null;
    this._channel = null;
    this._authenticated = false;
    this._failAllInFlight(SAYS.interrupted);

    if (code === CLOSE_REVOKED) {
      this._handleRevoked(SAYS.revoked);
      return;
    }

    this._emitStatus("offline", code === CLOSE_LAPTOP_OFFLINE ? SAYS.offline : SAYS.interrupted);
    this._scheduleReconnect();
  }

  _handleRevoked(reason) {
    this._clearReconnectTimer();
    this._generation += 1;
    this._closeSocket(1000, "revoked");
    this._pendingPair = null;
    this._session = null;
    clearSavedSession();
    this._emitStatus("revoked", reason);
    this._callbacks.onRevoked?.(reason);
  }

  async _handleEncryptedFrame(gen, ws, rawData) {
    if (gen !== this._generation || ws !== this._ws || !this._channel) return;

    let frameBytes;
    if (rawData instanceof ArrayBuffer) {
      frameBytes = new Uint8Array(rawData);
    } else if (rawData instanceof Uint8Array) {
      frameBytes = rawData;
    } else {
      this._abortProtocol(gen, SAYS.unreadable);
      return;
    }

    let plaintext;
    try {
      plaintext = await this._channel.decrypt(frameBytes);
    } catch {
      this._abortProtocol(gen, SAYS.unverified);
      return;
    }

    if (gen !== this._generation || plaintext.byteLength === 0) return;

    const tag = plaintext[0];
    if (tag === FRAME_JSON) {
      let msg;
      try {
        msg = JSON.parse(dec.decode(plaintext.subarray(1)));
      } catch {
        this._abortProtocol(gen, SAYS.unreadable);
        return;
      }
      this._dispatchJsonMessage(msg);
      return;
    }

    if (tag === FRAME_CHUNK) {
      await this._dispatchStreamChunk(plaintext);
      return;
    }

    this._abortProtocol(gen, SAYS.unreadable);
  }

  _abortProtocol(gen, reason) {
    if (gen !== this._generation) return;
    this._closeSocket(1002, "protocol_error");
    this._emitStatus("offline", reason);
    this._scheduleReconnect();
  }

  _dispatchJsonMessage(msg) {
    if (!msg || typeof msg !== "object") return;

    if (msg.id !== undefined) {
      const pending = this._pendingRpc.get(msg.id);
      if (!pending) return;
      this._pendingRpc.delete(msg.id);

      if (!msg.ok) {
        const code = msg.error?.code || "error";
        const message = msg.error?.message || code;
        pending.reject(makeError(code, message));
        return;
      }

      if (msg.stream === true) {
        this._activeStreams.set(msg.id, {
          resolve: pending.resolve,
          reject: pending.reject,
          contentType: msg.content_type || "application/octet-stream",
          encoding: msg.encoding || "identity",
          etag: msg.etag || "",
          chunks: [],
          totalBytes: 0,
        });
        return;
      }

      pending.resolve(msg.result);
      return;
    }

    if (typeof msg.event === "string") {
      this._emitEvent(msg);
      if (msg.event === "session.revoked") {
        this._handleRevoked(msg.reason || SAYS.revoked);
      }
    }
  }

  async _dispatchStreamChunk(plaintext) {
    if (plaintext.byteLength < 6) return;
    const view = new DataView(plaintext.buffer, plaintext.byteOffset, plaintext.byteLength);
    const reqId = view.getUint32(1, false);
    const flags = plaintext[5];
    const payload = plaintext.subarray(6);

    const stream = this._activeStreams.get(reqId);
    if (!stream) return;

    if (payload.byteLength > 0) {
      stream.chunks.push(payload.slice());
      stream.totalBytes += payload.byteLength;
    }

    if ((flags & 1) !== 0) {
      this._activeStreams.delete(reqId);
      let bytes = new Uint8Array(stream.totalBytes);
      let offset = 0;
      for (const chunk of stream.chunks) {
        bytes.set(chunk, offset);
        offset += chunk.byteLength;
      }
      if (stream.encoding === "gzip" && bytes.byteLength > 0) {
        try {
          bytes = await gunzip(bytes);
        } catch (err) {
          stream.reject(makeError("decompress_failed", SAYS.damaged));
          return;
        }
      }
      stream.resolve({
        bytes,
        contentType: stream.contentType,
        etag: stream.etag,
      });
    }
  }

  _sendJsonPayload(obj) {
    const jsonBytes = enc.encode(JSON.stringify(obj));
    const plaintext = new Uint8Array(1 + jsonBytes.byteLength);
    plaintext[0] = FRAME_JSON;
    plaintext.set(jsonBytes, 1);

    const gen = this._generation;
    const task = async () => {
      if (
        gen !== this._generation ||
        !this._channel ||
        !this._ws ||
        this._ws.readyState !== WebSocket.OPEN
      ) {
        throw makeError("disconnected", SAYS.notConnected);
      }
      const wire = await this._channel.encrypt(plaintext);
      if (gen !== this._generation || !this._ws || this._ws.readyState !== WebSocket.OPEN) {
        throw makeError("disconnected", SAYS.notConnected);
      }
      this._ws.send(wire);
    };

    const next = this._sendChain.then(task, task);
    this._sendChain = next.catch(() => {});
    return next;
  }

  _sendRawRequest(body) {
    const id = this._nextReqId++;
    const payload = { id, ...body };
    return new Promise((resolve, reject) => {
      this._pendingRpc.set(id, { resolve, reject });
      this._sendJsonPayload(payload).catch((err) => {
        if (this._pendingRpc.delete(id)) reject(err);
      });
    });
  }

  call(method, params = {}) {
    if (!this._authenticated) {
      return Promise.reject(makeError("disconnected", SAYS.notConnected));
    }
    return this._sendRawRequest({
      op: "api.call",
      method,
      params: params ?? {},
    });
  }

  getAsset(path) {
    if (!this._authenticated) {
      return Promise.reject(makeError("disconnected", SAYS.notConnected));
    }
    return this._sendRawRequest({
      op: "asset.get",
      path,
      accept_gzip: typeof DecompressionStream === "function",
    });
  }
}

// --- Bootstrapper Shell UI Controller ---------------------------------------

function initBootstrapper() {
  const shellEl = document.getElementById("boot-shell");
  const appEl = document.getElementById("remote-app");
  if (!shellEl || !appEl) return;

  // Immediately strip pairing secrets from the URL fragment before doing anything else.
  const initialHash = location.hash;
  if (initialHash && initialHash.length > 1) {
    history.replaceState(null, "", location.pathname);
  }

  // Register minimal shell Service Worker for standalone PWA installability.
  if ("serviceWorker" in navigator) {
    navigator.serviceWorker.register("./sw.js", { scope: "./" }).catch(() => {});
  }

  // Track Android / Chromium install prompt.
  let deferredInstallPrompt = null;
  window.addEventListener("beforeinstallprompt", (event) => {
    event.preventDefault();
    deferredInstallPrompt = event;
  });
  window.addEventListener("appinstalled", () => {
    deferredInstallPrompt = null;
  });

  const views = {
    welcome: document.getElementById("view-welcome"),
    connecting: document.getElementById("view-connecting"),
    offline: document.getElementById("view-offline"),
    error: document.getElementById("view-error"),
  };

  const connectingTitle = document.getElementById("connecting-title");
  const connectingDetail = document.getElementById("connecting-detail");
  const offlineTitle = document.getElementById("offline-title");
  const offlineDetail = document.getElementById("offline-detail");
  const errorTitle = document.getElementById("error-title");
  const errorDetail = document.getElementById("error-detail");
  const pairForm = document.getElementById("pair-form");
  const pairInput = document.getElementById("pair-input");
  const pairFeedback = document.getElementById("pair-feedback");

  let appMounted = false;
  let mountedVersion = null;
  let mountedCleanup = null;
  const deviceInfo = detectDeviceInfo();

  function showBootView(name) {
    if (appMounted) return;
    shellEl.hidden = false;
    appEl.hidden = true;
    for (const [key, el] of Object.entries(views)) {
      if (el) el.hidden = key !== name;
    }
  }

  function unmountRemoteApp() {
    if (typeof mountedCleanup === "function") {
      try {
        mountedCleanup();
      } catch {
        // Ignore cleanup errors.
      }
    }
    mountedCleanup = null;
    appMounted = false;
    mountedVersion = null;
    appEl.replaceChildren();
    appEl.hidden = true;
    document.getElementById("bomcad-remote-css")?.remove();
    shellEl.hidden = false;
  }

  // What each way of failing to connect looks like on this page.
  const ERROR_SCREENS = {
    revoked: ["Access revoked", "This device was revoked on your Mac. Scan a new QR code in Settings › Remote to pair it again."],
    unauthorized: ["Access revoked", "This device was revoked on your Mac. Scan a new QR code in Settings › Remote to pair it again."],
    already_used: ["Pairing link already used", "Each pairing link works once. Make a new one in Settings › Remote on your Mac."],
    expired: ["Pairing link expired", "A pairing link works for ten minutes. Make a new one in Settings › Remote on your Mac."],
    invalid_secret: ["Pairing link not recognized", "Your Mac didn't recognize this pairing link. Make a new one in Settings › Remote on your Mac."],
    broken_link: ["Pairing link incomplete", "This isn't a whole pairing link. Scan the QR code again, or copy the link again from Settings › Remote on your Mac."],
    host_proof_invalid: ["Couldn't confirm it's your Mac", "This page couldn't confirm it was talking to your Mac, so it stopped before sending anything. Make a new pairing link in Settings › Remote on your Mac and pair again."],
  };

  function showErrorScreen(code) {
    unmountRemoteApp();
    const [title, detail] = ERROR_SCREENS[code] || [
      "Couldn't connect",
      "Scan a new QR code in Settings › Remote on your Mac to pair this device.",
    ];
    errorTitle.textContent = title;
    errorDetail.textContent = detail;
    showBootView("error");
  }

  async function mountLaptopApp(tunnelInstance, saved) {
    if (appMounted && mountedVersion && saved.appVersion && saved.appVersion === mountedVersion) {
      return;
    }

    if (!appMounted) {
      connectingTitle.textContent = "Loading Bomcad";
      connectingDetail.textContent = saved.hostName
        ? `Fetching the app directly from ${saved.hostName}…`
        : "Fetching the app directly from your Mac…";
      showBootView("connecting");
    }

    const bootAsset = await tunnelInstance.getAsset("/app/boot.json");
    const bootMeta = JSON.parse(dec.decode(bootAsset.bytes));
    const cssPath = bootMeta?.files?.css || "/app/remote.css";
    const jsPath = bootMeta?.files?.js || "/app/remote.js";

    const [cssAsset, jsAsset] = await Promise.all([
      tunnelInstance.getAsset(cssPath),
      tunnelInstance.getAsset(jsPath),
    ]);

    if (appMounted) {
      unmountRemoteApp();
    }

    let styleEl = document.getElementById("bomcad-remote-css");
    if (!styleEl) {
      styleEl = document.createElement("style");
      styleEl.id = "bomcad-remote-css";
      document.head.append(styleEl);
    }
    styleEl.textContent = dec.decode(cssAsset.bytes);

    const blobUrl = URL.createObjectURL(
      new Blob([jsAsset.bytes], { type: "text/javascript" }),
    );
    let mod;
    try {
      mod = await import(blobUrl);
    } finally {
      URL.revokeObjectURL(blobUrl);
    }

    if (!mod || typeof mod.mount !== "function") {
      throw makeError("invalid_remote_bundle", "Your Mac did not serve a valid remote app.");
    }

    const tunnelApi = {
      call: (method, params) => tunnelInstance.call(method, params),
      getAsset: (path) => tunnelInstance.getAsset(path),
      onEvent: (fn) => tunnelInstance.onEvent(fn),
      onStatus: (fn) => tunnelInstance.onStatus(fn),
      reconnect: () => tunnelInstance.reconnect(),
      unpair: () => tunnelInstance.unpair(),
    };

    const sessionInfo = {
      get deviceId() {
        return tunnelInstance.savedSession?.deviceId || saved.deviceId;
      },
      get label() {
        return tunnelInstance.savedSession?.label || saved.label;
      },
      get prefix() {
        return tunnelInstance.savedSession?.prefix || saved.prefix;
      },
      get hostName() {
        return tunnelInstance.savedSession?.hostName || saved.hostName;
      },
      get hostId() {
        return tunnelInstance.savedSession?.hostId || saved.hostId;
      },
      get appVersion() {
        return tunnelInstance.savedSession?.appVersion || bootMeta?.version || saved.appVersion;
      },
      get canInstallPwa() {
        return deferredInstallPrompt !== null && !isStandaloneMode();
      },
      get isStandalone() {
        return isStandaloneMode();
      },
      isIOS: deviceInfo.isIOS,
      async promptInstallPwa() {
        if (!deferredInstallPrompt) return false;
        const promptEvent = deferredInstallPrompt;
        deferredInstallPrompt = null;
        await promptEvent.prompt();
        const choice = await promptEvent.userChoice;
        return choice?.outcome === "accepted";
      },
    };

    shellEl.hidden = true;
    appEl.replaceChildren();
    appEl.hidden = false;
    mountedVersion = saved.appVersion || bootMeta?.version || "loaded";
    appMounted = true;
    mountedCleanup = await mod.mount(appEl, tunnelApi, sessionInfo);
  }

  const connectingAction = document.getElementById("btn-connecting-cancel");

  const tunnel = new BomcadTunnel({
    onPhase(phase, hostName) {
      if (appMounted) return;
      if (phase === "pairing") {
        connectingTitle.textContent = "Pairing with your Mac";
        connectingDetail.textContent = "Securing the connection to your Mac…";
        if (connectingAction) connectingAction.textContent = "Cancel pairing";
      } else {
        connectingTitle.textContent = hostName ? `Connecting to ${hostName}` : "Connecting to your Mac";
        connectingDetail.textContent = "Securing the connection to your Mac…";
        if (connectingAction) connectingAction.textContent = "Unpair this device";
      }
      showBootView("connecting");
    },
    async onAuthenticated(saved) {
      await mountLaptopApp(tunnel, saved);
    },
    onStatus(status) {
      if (appMounted) return;
      if (status.state === "offline") {
        const hostName = tunnel.savedSession?.hostName;
        offlineTitle.textContent = hostName ? `${hostName} is offline` : "Your Mac is offline";
        offlineDetail.textContent =
          "Open Bomcad on your Mac and check that remote access is on in Settings › Remote.";
        showBootView("offline");
      }
    },
    onRevoked() {
      showErrorScreen("revoked");
    },
    onFatalError(code) {
      showErrorScreen(code);
    },
    onUnpaired() {
      unmountRemoteApp();
      pairFeedback.textContent = "";
      pairFeedback.hidden = true;
      showBootView("welcome");
    },
  });

  // Wire up shell buttons.
  document.getElementById("btn-retry")?.addEventListener("click", () => {
    tunnel.reconnect();
  });

  document.getElementById("btn-offline-unpair")?.addEventListener("click", () => {
    tunnel.unpair();
  });

  document.getElementById("btn-connecting-cancel")?.addEventListener("click", () => {
    if (tunnel.pendingPair) {
      tunnel.cancelPairing();
    } else {
      tunnel.unpair();
    }
  });

  document.getElementById("btn-error-welcome")?.addEventListener("click", () => {
    unmountRemoteApp();
    pairFeedback.textContent = "";
    pairFeedback.hidden = true;
    showBootView("welcome");
    pairInput?.focus();
  });

  pairForm?.addEventListener("submit", (event) => {
    event.preventDefault();
    pairFeedback.hidden = true;
    pairFeedback.textContent = "";
    try {
      const parsed = parsePairingInput(pairInput.value);
      pairInput.value = "";
      tunnel.startPairing(parsed);
    } catch (err) {
      pairFeedback.textContent = err.message;
      pairFeedback.hidden = false;
    }
  });

  // Fast resume when phone/tablet wakes or regains network.
  window.addEventListener("online", () => {
    if (tunnel.status === "offline") tunnel.reconnect();
  });
  document.addEventListener("visibilitychange", () => {
    if (document.visibilityState === "visible" && tunnel.status === "offline") {
      tunnel.reconnect();
    }
  });

  // Boot order: pairing fragment -> saved session -> welcome screen.
  if (initialHash && initialHash.length > 1) {
    try {
      const parsed = parsePairingInput(initialHash);
      tunnel.startPairing(parsed);
      return;
    } catch {
      showErrorScreen("broken_link");
      return;
    }
  }

  if (tunnel.startSavedSession()) {
    return;
  }

  showBootView("welcome");
}

if (typeof document !== "undefined") {
  if (document.readyState === "loading") {
    document.addEventListener("DOMContentLoaded", initBootstrapper, { once: true });
  } else {
    initBootstrapper();
  }
}
