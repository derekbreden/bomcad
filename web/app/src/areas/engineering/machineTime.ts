/** All minutes refer to one setup or one finished unit. Other fixed dollars apply once. */
export interface MachineTime {
  setupMinutes: string;
  cycleMinutes: string;
  hourlyRate: string;
}

export interface MachineEstimate extends MachineTime {
  fixedCost: string;
}

function amount(text: string, decimals: number) {
  if (typeof text !== "string" || text.length > 24 || !/^(?:\d+\.?\d*|\.\d+)$/.test(text)) return;
  const [whole, portion = ""] = text.split(".");
  if (portion.length > decimals) return;
  const result = Number(whole + portion.padEnd(decimals, "0"));
  if (Number.isSafeInteger(result)) return result;
}

export function cents(text: string) {
  return amount(text, 2) ?? NaN;
}

export function machineCost(quantity: number, fixed: string, time: MachineTime) {
  if (!Number.isSafeInteger(quantity) || quantity < 1 || quantity > 100000) return;
  const setup = amount(time.setupMinutes || "0", 3);
  const cycle = amount(time.cycleMinutes || "0", 3);
  const rate = amount(time.hourlyRate, 2);
  const other = amount(fixed || "0", 2);
  if (setup == null || cycle == null || !(setup || cycle) || !rate || other == null) return;
  const duration = setup + quantity * cycle;
  if (!Number.isSafeInteger(duration)) return;
  // Round one shop charge to cents after combining the setup and every cycle.
  const charge = Number((BigInt(duration) * BigInt(rate) + 30000n) / 60000n);
  if (!Number.isSafeInteger(charge + other)) return;
  const estimate: MachineEstimate = {
    setupMinutes: String(setup / 1000), cycleMinutes: String(cycle / 1000),
    hourlyRate: (rate / 100).toFixed(2), fixedCost: (other / 100).toFixed(2),
  };
  return { estimate, charge: charge / 100, total: (charge + other) / 100, minutes: duration / 1000 };
}

export function savedMachine(config?: Record<string, unknown> | null): MachineEstimate | undefined {
  const record = config?.machine_time;
  if (!record || typeof record !== "object") return;
  const terms = record as Partial<MachineEstimate>;
  const { cycleMinutes, setupMinutes, hourlyRate, fixedCost } = terms;
  if (typeof cycleMinutes !== "string" || typeof setupMinutes !== "string" ||
      typeof hourlyRate !== "string" || typeof fixedCost !== "string") return;
  return { cycleMinutes, setupMinutes, hourlyRate, fixedCost };
}

export function durationLabel(minutes: number) {
  const hours = Math.floor(minutes / 60);
  const rest = Number((minutes - 60 * hours).toFixed(3));
  return (hours ? hours + " h" : "") + (rest ? (hours ? " " : "") + rest + " min" : "");
}
