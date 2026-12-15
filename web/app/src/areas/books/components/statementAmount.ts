// A missing or mistyped balance must never turn into an entered zero.
export function statementAmount(input: string): string | null {
  const amount = input.trim();
  if (!/^-?\$?(?:(?:\d{1,3}(?:,\d{3})+|\d+)(?:\.\d{0,2})?|\.\d{1,2})$/.test(amount)) return null;
  const [whole, cents = ""] = amount.replace(/[$,]/g, "").split(".");
  return `${whole === "-" ? "-0" : whole || "0"}.${cents.padEnd(2, "0")}`;
}
