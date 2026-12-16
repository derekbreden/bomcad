const counts = { ea: "Each", pair: "Pair", set: "Set", pack: "Pack", roll: "Roll" };
const units: Record<string, string> = {
  ...counts,
  in: "Inch", ft: "Foot", yd: "Yard", mm: "Millimeter", cm: "Centimeter", m: "Meter", km: "Kilometer",
  lb: "Pound", oz: "Ounce", g: "Gram", kg: "Kilogram", mg: "Milligram",
  gal: "Gallon", l: "Liter", ml: "Milliliter", mm3: "Cubic millimeter", cm3: "Cubic centimeter", m3: "Cubic meter",
  ft2: "Square foot", mm2: "Square millimeter", cm2: "Square centimeter", m2: "Square meter",
  hr: "Hour", min: "Minute", sec: "Second", day: "Day", amp: "Ampere", volt: "Volt", watt: "Watt", kw: "Kilowatt",
};

export const unitOptions = Object.entries(units).map(([value, name]) => ({
  value, label: Object.hasOwn(counts, value) ? name : name + " (" + value + ")",
}));

const aliases = new Map<string, string>([
  ["inches", "in"], ["feet", "ft"], ["yards", "yd"], ["yds", "yd"], ["yrd", "yd"],
  ["lbs", "lb"], ["square feet", "ft2"], ["pcs", "ea"], ["piece", "ea"], ["pieces", "ea"],
]);
for (const [code, name] of Object.entries(units)) {
  const singular = name.toLowerCase();
  aliases.set(code, code);
  aliases.set(singular, code);
  if (!["ea", "ft", "ft2", "in"].includes(code)) aliases.set(singular + "s", code);
}

export function stockUnit(input: string) {
  const key = input.trim().toLowerCase().replace(/metre(?=s?$)/, "meter").replace(/litre(?=s?$)/, "liter");
  return aliases.get(key || "ea");
}

export function countedUnit(unit: string) {
  return Object.hasOwn(counts, unit.toLowerCase());
}

export function priceUnit(price: string, unit: string) {
  return unit === "ea" ? price : price + "/" + unit;
}
