/** A bundle's script file when nothing names another. */
export const DEFAULT_SCRIPT = "app.seed.rhai";

/** One file of a bundle: text the operator can edit, or bytes that are not
 *  valid UTF-8, which are carried as they are. */
export type BundleFile =
  | { path: string; text: string }
  | { path: string; bytes: Uint8Array };

export function isText(file: BundleFile): file is { path: string; text: string } {
  return "text" in file;
}

/** Normalise a bundle path as the daemon does: relative, `/`-separated, with
 *  `.` and `..` resolved lexically. The empty string names the bundle root. */
// spec: UI#bundle-editor
export function normalisePath(raw: string): { path: string } | { error: string } {
  if (raw.includes("\0")) return { error: "A path may not hold a null character." };
  if (raw.startsWith("/")) return { error: "A path is relative to the bundle." };
  const parts: string[] = [];
  for (const segment of raw.split("/")) {
    if (segment === "" || segment === ".") continue;
    if (segment === "..") {
      if (parts.pop() === undefined) return { error: "The path climbs out of the bundle." };
      continue;
    }
    parts.push(segment);
  }
  return { path: parts.join("/") };
}

/** Why `raw` cannot be a file's path beside the files at `others`, or null
 *  when it can. `others` are normalised paths. */
// spec: UI#bundle-editor
export function pathProblem(raw: string, others: string[]): string | null {
  const normalised = normalisePath(raw);
  if ("error" in normalised) return normalised.error;
  const path = normalised.path;
  if (path === "") return "Give the file a name.";
  for (const other of others) {
    if (other === path) return `${path} already exists.`;
    if (path.startsWith(`${other}/`)) return `${other} is a file, not a folder.`;
    if (other.startsWith(`${path}/`)) return `${path} is a folder holding ${other}.`;
  }
  return null;
}

const decoder = new TextDecoder("utf-8", { fatal: true });

/** A file read from `bytes`: text where they are valid UTF-8. */
export function fileOf(path: string, bytes: Uint8Array): BundleFile {
  try {
    return { path, text: decoder.decode(bytes) };
  } catch {
    return { path, bytes };
  }
}

export function bytesOf(file: BundleFile): Uint8Array {
  return isText(file) ? new TextEncoder().encode(file.text) : file.bytes;
}

/** Bytes per `String.fromCharCode` call: well under the engines' argument
 *  limits, and few enough calls that a large file encodes quickly. */
const CHUNK = 0x8000;

export function toBase64(bytes: Uint8Array): string {
  const chunks: string[] = [];
  for (let i = 0; i < bytes.length; i += CHUNK) {
    chunks.push(String.fromCharCode(...bytes.subarray(i, i + CHUNK)));
  }
  return btoa(chunks.join(""));
}

function fromBase64(encoded: string): Uint8Array {
  const binary = atob(encoded);
  const bytes = new Uint8Array(binary.length);
  for (let i = 0; i < binary.length; i++) bytes[i] = binary.charCodeAt(i);
  return bytes;
}

/** The files of a bundle in its wire form, in path order. */
export function filesFromWire(wire: Record<string, string>): BundleFile[] {
  return Object.keys(wire)
    .sort()
    .map((path) => fileOf(path, fromBase64(wire[path])));
}

/** A bundle's wire form: each path to its base64-encoded contents. */
export function filesToWire(files: BundleFile[]): Record<string, string> {
  return Object.fromEntries(files.map((f) => [f.path, toBase64(bytesOf(f))]));
}

/** Whether two sets of files hold the same paths with the same contents. */
export function sameFiles(a: BundleFile[], b: BundleFile[]): boolean {
  if (a.length !== b.length) return false;
  const byPath = new Map(b.map((f) => [f.path, f]));
  return a.every((f) => {
    const other = byPath.get(f.path);
    return other !== undefined && sameContents(f, other);
  });
}

/** Whether two files hold the same contents. Text is valid UTF-8 and bytes
 *  are not, so a text file never matches a binary one. */
function sameContents(a: BundleFile, b: BundleFile): boolean {
  if (isText(a) || isText(b)) return isText(a) && isText(b) && a.text === b.text;
  return a.bytes.length === b.bytes.length && a.bytes.every((byte, i) => byte === b.bytes[i]);
}
