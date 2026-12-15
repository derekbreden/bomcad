import { useEffect, useState } from "react";

const SAP_CODES_STORAGE_KEY = "bomcad.show_sap_codes";
const SAP_CODES_EVENT = "bomcad:show-sap-codes-changed";
const DEV_BAR_STORAGE_KEY = "bomcad.show_developer_bar";
const DEV_BAR_EVENT = "bomcad:show-developer-bar-changed";

export function getShowDeveloperBar(): boolean {
  if (typeof window === "undefined") return false;
  try {
    return window.localStorage.getItem(DEV_BAR_STORAGE_KEY) === "1";
  } catch {
    return false;
  }
}

export function setShowDeveloperBar(enabled: boolean): void {
  if (typeof window === "undefined") return;
  try {
    window.localStorage.setItem(DEV_BAR_STORAGE_KEY, enabled ? "1" : "0");
  } catch {
    // Ignore storage errors in restricted contexts.
  }
  window.dispatchEvent(new CustomEvent<boolean>(DEV_BAR_EVENT, { detail: enabled }));
}

export function useShowDeveloperBar(): [boolean, (enabled: boolean) => void] {
  const [showDevBar, setLocal] = useState<boolean>(() => getShowDeveloperBar());

  useEffect(() => {
    const onCustom = (evt: Event) => {
      const detail = (evt as CustomEvent<boolean>).detail;
      setLocal(typeof detail === "boolean" ? detail : getShowDeveloperBar());
    };
    const onStorage = (evt: StorageEvent) => {
      if (evt.key === DEV_BAR_STORAGE_KEY) {
        setLocal(getShowDeveloperBar());
      }
    };
    window.addEventListener(DEV_BAR_EVENT, onCustom);
    window.addEventListener("storage", onStorage);
    return () => {
      window.removeEventListener(DEV_BAR_EVENT, onCustom);
      window.removeEventListener("storage", onStorage);
    };
  }, []);

  return [showDevBar, setShowDeveloperBar];
}

export function getShowSapCodes(): boolean {
  if (typeof window === "undefined") return false;
  try {
    return window.localStorage.getItem(SAP_CODES_STORAGE_KEY) === "1";
  } catch {
    return false;
  }
}

export function setShowSapCodes(enabled: boolean): void {
  if (typeof window === "undefined") return;
  try {
    window.localStorage.setItem(SAP_CODES_STORAGE_KEY, enabled ? "1" : "0");
  } catch {
    // Ignore storage errors in restricted contexts.
  }
  window.dispatchEvent(new CustomEvent<boolean>(SAP_CODES_EVENT, { detail: enabled }));
}

export function useShowSapCodes(): [boolean, (enabled: boolean) => void] {
  const [showSapCodes, setLocal] = useState<boolean>(() => getShowSapCodes());

  useEffect(() => {
    const onCustom = (evt: Event) => {
      const detail = (evt as CustomEvent<boolean>).detail;
      setLocal(typeof detail === "boolean" ? detail : getShowSapCodes());
    };
    const onStorage = (evt: StorageEvent) => {
      if (evt.key === SAP_CODES_STORAGE_KEY) {
        setLocal(getShowSapCodes());
      }
    };
    window.addEventListener(SAP_CODES_EVENT, onCustom);
    window.addEventListener("storage", onStorage);
    return () => {
      window.removeEventListener(SAP_CODES_EVENT, onCustom);
      window.removeEventListener("storage", onStorage);
    };
  }, []);

  return [showSapCodes, setShowSapCodes];
}
