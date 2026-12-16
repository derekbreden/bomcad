export function delimitedRows(source: string): string[][] {
  const separator = source.split(/\r?\n/, 1)[0].includes("\t") ? "\t" : ",";
  const rows: string[][] = [];
  let row: string[] = [];
  let cell = "";
  let quoted = false;
  const text = source.replace(/^\uFEFF/, "").replace(/\r\n?/g, "\n") + "\n";
  for (let i = 0; i < text.length; i++) {
    const c = text[i];
    if (c === '"' && quoted && text[i + 1] === '"') {
      cell += '"';
      i++;
    } else if (c === '"' && (quoted || !cell.trim())) {
      quoted = !quoted;
    } else if (!quoted && (c === separator || c === "\n")) {
      row.push(cell.trim());
      cell = "";
      if (c === "\n") {
        if (row.some(Boolean)) rows.push(row);
        row = [];
      }
    } else {
      cell += c;
    }
  }
  if (quoted) throw new Error("A quoted cell is missing its closing quotation mark.");
  if (!rows.length) throw new Error("Enter at least one row.");
  return rows;
}
