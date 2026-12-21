export interface PrintMaterialSpec {
  code: string;
  label: string;
  name: string;
  densityGcm3: number;
  costPerKgUsd: number;
  defaultSpoolGrams: number;
  color: string;
  nozzleTempC: number;
  bedTempC: number;
  useNote: string;
  primarySwatch?: boolean;
}

export const PRINT_MATERIALS: readonly PrintMaterialSpec[] = [
  {
    code: "PLA",
    label: "PLA",
    name: "PLA Rapid Prototype",
    densityGcm3: 1.24,
    costPerKgUsd: 20,
    defaultSpoolGrams: 1000,
    color: "#D9481E",
    nozzleTempC: 210,
    bedTempC: 60,
    useNote: "Indoor Prototype",
    primarySwatch: true,
  },
  {
    code: "PETG",
    label: "PETG",
    name: "PETG Chemical-Resistant",
    densityGcm3: 1.27,
    costPerKgUsd: 24,
    defaultSpoolGrams: 1000,
    color: "#095D56",
    nozzleTempC: 240,
    bedTempC: 80,
    useNote: "Indoor / Splash",
    primarySwatch: true,
  },
  {
    code: "ABS",
    label: "ABS",
    name: "ABS Rigid Enclosure",
    densityGcm3: 1.04,
    costPerKgUsd: 26,
    defaultSpoolGrams: 1000,
    color: "#234E82",
    nozzleTempC: 250,
    bedTempC: 100,
    useNote: "Heat-Resistant",
    primarySwatch: true,
  },
  {
    code: "TPU",
    label: "TPU",
    name: "TPU Flexible Elastomer",
    densityGcm3: 1.21,
    costPerKgUsd: 32,
    defaultSpoolGrams: 1000,
    color: "#6E4B9E",
    nozzleTempC: 225,
    bedTempC: 50,
    useNote: "Flexible / Seals",
    primarySwatch: true,
  },
  {
    code: "ASA",
    label: "ASA",
    name: "ASA Weatherproof UV-Stable",
    densityGcm3: 1.07,
    costPerKgUsd: 32,
    defaultSpoolGrams: 1000,
    color: "#1D4ED8",
    nozzleTempC: 255,
    bedTempC: 100,
    useNote: "Outdoor / UV Rated",
  },
  {
    code: "PLA+",
    label: "PLA+",
    name: "PLA+ Tough",
    densityGcm3: 1.24,
    costPerKgUsd: 22,
    defaultSpoolGrams: 1000,
    color: "#C2410C",
    nozzleTempC: 215,
    bedTempC: 60,
    useNote: "Tough Prototype",
  },
  {
    code: "PLA-CF",
    label: "PLA-CF",
    name: "PLA Carbon Fiber",
    densityGcm3: 1.22,
    costPerKgUsd: 38,
    defaultSpoolGrams: 1000,
    color: "#334155",
    nozzleTempC: 220,
    bedTempC: 60,
    useNote: "Stiff Matte",
  },
  {
    code: "PETG-CF",
    label: "PETG-CF",
    name: "PETG Carbon Fiber",
    densityGcm3: 1.25,
    costPerKgUsd: 40,
    defaultSpoolGrams: 1000,
    color: "#1E3A3A",
    nozzleTempC: 255,
    bedTempC: 80,
    useNote: "Stiff Splash-Proof",
  },
  {
    code: "PET-GF",
    label: "PET-GF",
    name: "PET Glass-Fiber",
    densityGcm3: 1.35,
    costPerKgUsd: 45,
    defaultSpoolGrams: 1000,
    color: "#1F2428",
    nozzleTempC: 280,
    bedTempC: 85,
    useNote: "Structural / Rigid",
  },
  {
    code: "PET-CF",
    label: "PET-CF",
    name: "PET Carbon-Fiber",
    densityGcm3: 1.29,
    costPerKgUsd: 48,
    defaultSpoolGrams: 500,
    color: "#1F2428",
    nozzleTempC: 285,
    bedTempC: 85,
    useNote: "High-Stiffness",
  },
  {
    code: "PA-CF",
    label: "PA-CF",
    name: "Nylon Carbon Fiber",
    densityGcm3: 1.18,
    costPerKgUsd: 55,
    defaultSpoolGrams: 500,
    color: "#181C20",
    nozzleTempC: 290,
    bedTempC: 100,
    useNote: "Engineering Nylon",
  },
  {
    code: "PA12-CF",
    label: "PA12-CF",
    name: "PA12-CF Carbon-Filled Nylon",
    densityGcm3: 1.15,
    costPerKgUsd: 95,
    defaultSpoolGrams: 1000,
    color: "#111827",
    nozzleTempC: 290,
    bedTempC: 100,
    useNote: "Structural / High-Temp",
  },
  {
    code: "PC",
    label: "PC",
    name: "Polycarbonate",
    densityGcm3: 1.2,
    costPerKgUsd: 50,
    defaultSpoolGrams: 1000,
    color: "#475569",
    nozzleTempC: 275,
    bedTempC: 105,
    useNote: "Impact / High-Temp",
  },
];

export const PRIMARY_SWATCHES = PRINT_MATERIALS.filter(m => m.primarySwatch);

export const MATERIAL_BY_CODE: Readonly<Record<string, PrintMaterialSpec>> = Object.fromEntries(
  PRINT_MATERIALS.map(spec => [spec.code, spec]),
);

export function normalizeMaterialCode(raw?: string | null): string {
  const clean = (raw ?? "").trim().toUpperCase().replace(/\s+/g, " ");
  if (!clean) return "PLA";
  const hyphenated = clean.replace(/\s+/g, "-");
  const ordered = [
    "PA12-CF",
    "PETG-CF",
    "PLA-CF",
    "PET-GF",
    "PET-CF",
    "PA-CF",
    "PLA+",
    "PETG",
    "ASA",
    "ABS",
    "TPU",
    "PLA",
    "PC",
  ];
  for (const code of ordered) {
    if (clean === code || clean.includes(code) || hyphenated.includes(code)) return code;
  }
  if (clean.includes("PETG")) return "PETG";
  if (clean.includes("NYLON") || clean.includes("PA6") || clean.includes("PA12")) return "PA-CF";
  if (clean.includes("POLYCARBONATE")) return "PC";
  return clean.split(/[\s;,/]+/)[0] || "PLA";
}

export function materialSpecFor(raw?: string | null): PrintMaterialSpec {
  const code = normalizeMaterialCode(raw);
  return MATERIAL_BY_CODE[code] ?? {
    code,
    label: code,
    name: code,
    densityGcm3: 1.24,
    costPerKgUsd: 28,
    defaultSpoolGrams: 1000,
    color: "#334155",
    nozzleTempC: 220,
    bedTempC: 60,
    useNote: "Custom Filament",
  };
}

export interface IdeaPreset {
  id: "keychain" | "phone-stand" | "planter" | "desk-bin" | "helmet";
  name: string;
  grams: number;
  mins: number;
  statsLabel: string;
}

export const IDEA_PRESETS: readonly IdeaPreset[] = [
  { id: "keychain", name: "Keychain", grams: 15, mins: 40, statsLabel: "~15 g · 40 m" },
  { id: "phone-stand", name: "Phone stand", grams: 45, mins: 120, statsLabel: "~45 g · 2 h" },
  { id: "planter", name: "Planter / mug", grams: 125, mins: 300, statsLabel: "~125 g · 5 h" },
  { id: "desk-bin", name: "Desk bin", grams: 280, mins: 660, statsLabel: "~280 g · 11 h" },
  { id: "helmet", name: "Full helmet", grams: 750, mins: 1680, statsLabel: "~750 g · 28 h" },
];

export interface PrinterPaybackPreset {
  label: string;
  price: number;
}

export const PRINTER_PAYBACK_PRESETS: readonly PrinterPaybackPreset[] = [
  { label: "Paid off", price: 0 },
  { label: "Mini", price: 225 },
  { label: "Desktop", price: 400 },
  { label: "Enclosed", price: 900 },
];

export const STL_INFILL_PRESETS = [
  { id: "light", label: "Light (10%)", factor: 0.28 },
  { id: "standard", label: "Standard (15%)", factor: 0.35 },
  { id: "strong", label: "Strong (40%)", factor: 0.55 },
  { id: "solid", label: "Solid (100%)", factor: 1.0 },
] as const;

export const SPOOL_WEIGHT_OPTIONS = [250, 500, 1000, 2000, 3000] as const;
