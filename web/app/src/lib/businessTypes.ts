import type { BusinessProfile } from "../types/domain";

/** What a company does, as a person picks it when adding a company. */
export const BUSINESS_TYPES: Array<{ id: BusinessProfile; title: string; summary: string }> = [
  { id: "hardware_d2c", title: "Hardware product", summary: "3D parts, bills of materials, assembly builds and landed costs." },
  { id: "ag_farm", title: "Farm", summary: "Schedule F books, crops and livestock, equipment, loans and fuel credits." },
  { id: "cnc_job_shop", title: "CNC job shop", summary: "Quotes, toolpaths, bar stock, shop-floor time and quality certificates." },
  { id: "local_service", title: "Field service", summary: "Recurring routes, Friday batch billing and visits logged offline." },
  { id: "smb_general", title: "Small business", summary: "Invoices, bills, bank reconciliation and books for your accountant." },
  {
    id: "enterprise_mfg",
    title: "Manufacturer with several plants",
    summary: "Planning across plants, work centers, purchasing and consolidated books.",
  },
];
