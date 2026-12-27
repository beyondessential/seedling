import type { MeshConnection, MeshConnectionsPage } from "./types";

/** What narrows the connection log, each absent for no narrowing. */
export interface ConnectionFilter {
  node?: string;
  service?: string;
  from?: string;
  to?: string;
}

/** The most entries that a server gives at once. */
// spec: MSHM#listing-connections
const EXPORT_PAGE = 500;

// spec: MSHM#connection-log-export
const COLUMNS = [
  "connection_id",
  "direction",
  "node_id",
  "mesh_name",
  "description",
  "service",
  "port",
  "protocol",
  "state",
  "reason",
  "count",
  "opened_at",
  "closed_at",
  "bytes_sent",
  "bytes_received",
] as const satisfies readonly (keyof MeshConnection)[];

/** A field as RFC 4180 has it. */
function quoted(value: string): string {
  return /[",\r\n]/.test(value) ? `"${value.replaceAll('"', '""')}"` : value;
}

/** An entry as a line of an export. */
// spec: MSHM#connection-log-export
function line(entry: MeshConnection): string {
  const fields = COLUMNS.map((column) => {
    const value = String(entry[column] ?? "");
    // A spreadsheet would run a description that looks like a formula, and
    // another node wrote it.
    return quoted(column === "description" && /^[=+\-@\t\r]/.test(value) ? `'${value}` : value);
  });
  return `${fields.join(",")}\r\n`;
}

/** Everything `page` gives, from the first page to the last, as the lines of
 *  a CSV file. */
// spec: MSHM#connection-log-export
export async function exportLines(
  page: (params: { limit: number; before?: number }) => Promise<MeshConnectionsPage>,
): Promise<string[]> {
  const lines = [`${COLUMNS.join(",")}\r\n`];
  let before: number | undefined;
  for (;;) {
    const { connections, more } = await page({
      limit: EXPORT_PAGE,
      ...(before !== undefined && { before }),
    });
    for (const entry of connections) lines.push(line(entry));
    before = connections.at(-1)?.connection_id;
    if (!more || before === undefined) return lines;
  }
}
