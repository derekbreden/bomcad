export function remainingUnits(ordered: number, received: number, scrap: number, remake: number) {
  return Math.max(0, Number((ordered - received - Math.max(0, scrap - remake)).toFixed(6)));
}
