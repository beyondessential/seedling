import {
  BUNDLE_FILE_LIMIT,
  BUNDLE_SIZE_LIMIT,
  type BundleFile,
  fileOf,
  normalisePath,
} from "./bundle";

const BLOCK = 512;
/** The most decompressed data read: a bundle's contents with a header for
 *  each file and as many entries that hold none, and room for long names. */
const TAR_LIMIT = BUNDLE_SIZE_LIMIT + 4 * BUNDLE_FILE_LIMIT * BLOCK * 2;

const utf8 = new TextDecoder("utf-8", { fatal: true });

export class ArchiveError extends Error {}

/** Gunzip `data`, refusing it once it would decompress past `limit`. */
async function gunzip(data: Uint8Array<ArrayBuffer>, limit: number): Promise<Uint8Array> {
  if (data.length < 2 || data[0] !== 0x1f || data[1] !== 0x8b) {
    throw new ArchiveError("The file is not a gzip-compressed tar archive.");
  }
  const stream = new ReadableStream<BufferSource>({
    start(controller) {
      controller.enqueue(data);
      controller.close();
    },
  }).pipeThrough(new DecompressionStream("gzip"));
  const reader = stream.getReader();
  const chunks: Uint8Array[] = [];
  let total = 0;
  try {
    for (;;) {
      const { done, value } = await reader.read();
      if (done) break;
      total += value.length;
      if (total > limit) {
        await reader.cancel();
        throw new ArchiveError("The archive is larger than any definition can be.");
      }
      chunks.push(value);
    }
  } catch (e) {
    if (e instanceof ArchiveError) throw e;
    throw new ArchiveError("The file is not a readable gzip-compressed archive.");
  }
  const out = new Uint8Array(total);
  let offset = 0;
  for (const chunk of chunks) {
    out.set(chunk, offset);
    offset += chunk.length;
  }
  return out;
}

function text(block: Uint8Array, start: number, length: number): string {
  const field = block.subarray(start, start + length);
  const end = field.indexOf(0);
  try {
    return utf8.decode(end === -1 ? field : field.subarray(0, end));
  } catch {
    throw new ArchiveError("An entry's name is not valid UTF-8.");
  }
}

function octal(block: Uint8Array, start: number, length: number): number {
  const field = block.subarray(start, start + length);
  if (field[0] & 0x80) {
    // Base-256, as GNU tar writes a number too large for octal.
    let n = 0;
    for (let i = 1; i < field.length; i++) n = n * 256 + field[i];
    return n;
  }
  const digits = new TextDecoder().decode(field).replace(/\0.*$/s, "").trim();
  if (!/^[0-7]*$/.test(digits)) throw new ArchiveError("The archive's headers are unreadable.");
  return digits === "" ? 0 : parseInt(digits, 8);
}

function checksumOk(block: Uint8Array): boolean {
  let sum = 0;
  for (let i = 0; i < BLOCK; i++) sum += i >= 148 && i < 156 ? 0x20 : block[i];
  return sum === octal(block, 148, 8);
}

/** The `path` record of a PAX extended header, if it has one. */
function paxPath(data: Uint8Array): string | null {
  let path: string | null = null;
  let offset = 0;
  while (offset < data.length) {
    const space = data.indexOf(0x20, offset);
    if (space === -1) break;
    const length = parseInt(new TextDecoder().decode(data.subarray(offset, space)), 10);
    if (!Number.isFinite(length) || length <= 0) {
      throw new ArchiveError("The archive's extended headers are unreadable.");
    }
    const record = data.subarray(space + 1, offset + length - 1);
    const eq = record.indexOf(0x3d);
    if (eq !== -1) {
      let key: string;
      let value: string;
      try {
        key = utf8.decode(record.subarray(0, eq));
        value = utf8.decode(record.subarray(eq + 1));
      } catch {
        throw new ArchiveError("An entry's name is not valid UTF-8.");
      }
      if (key === "path") path = value;
    }
    offset += length;
  }
  return path;
}

/**
 * Read a definition archive, in the form definition packing writes: a
 * gzip-compressed tar whose root is the bundle root. Only regular files and
 * directories are accepted, and each path is held to the bundle path rules
 * rather than rewritten, so the files are those the archive holds.
 */
// spec: UI#definition-forms
export async function readArchive(data: Uint8Array<ArrayBuffer>): Promise<BundleFile[]> {
  const tar = await gunzip(data, TAR_LIMIT);
  const files = new Map<string, BundleFile>();
  let total = 0;
  let others = 0;
  let longName: string | null = null;
  let offset = 0;
  while (offset + BLOCK <= tar.length) {
    const header = tar.subarray(offset, offset + BLOCK);
    if (header.every((b) => b === 0)) break;
    if (!checksumOk(header)) throw new ArchiveError("The file is not a tar archive.");
    const size = octal(header, 124, 12);
    const type = String.fromCharCode(header[156] || 0x30);
    const dataStart = offset + BLOCK;
    const dataEnd = dataStart + size;
    if (dataEnd > tar.length) throw new ArchiveError("The archive is cut short.");
    const contents = tar.subarray(dataStart, dataEnd);
    offset = dataStart + Math.ceil(size / BLOCK) * BLOCK;

    if (type === "L") {
      longName = text(contents, 0, contents.length);
      continue;
    }
    if (type === "x") {
      longName = paxPath(contents) ?? longName;
      continue;
    }
    if (type === "g") {
      others += 1;
      if (others > BUNDLE_FILE_LIMIT) {
        throw new ArchiveError(
          `The archive holds more than ${BUNDLE_FILE_LIMIT} entries that are not files.`,
        );
      }
      continue;
    }

    let raw = longName;
    longName = null;
    if (raw === null) {
      raw = text(header, 0, 100);
      // A POSIX ustar header carries the rest of a long path in its prefix.
      if (text(header, 257, 6) === "ustar") {
        const prefix = text(header, 345, 155);
        if (prefix) raw = `${prefix}/${raw}`;
      }
    }
    const normalised = normalisePath(raw);
    if ("error" in normalised) throw new ArchiveError(`${raw}: ${normalised.error}`);
    const path = normalised.path;

    if (type === "5") {
      others += 1;
      if (others > BUNDLE_FILE_LIMIT) {
        throw new ArchiveError(
          `The archive holds more than ${BUNDLE_FILE_LIMIT} entries that are not files.`,
        );
      }
      continue;
    }
    if (type !== "0" && type !== "7") {
      throw new ArchiveError(`${raw} is not a regular file or directory.`);
    }
    if (path === "") throw new ArchiveError(`${raw} names the bundle root.`);
    if (files.has(path)) throw new ArchiveError(`${path} appears twice.`);
    if (files.size >= BUNDLE_FILE_LIMIT) {
      throw new ArchiveError(`The archive holds more than ${BUNDLE_FILE_LIMIT} files.`);
    }
    total += path.length + size;
    if (total > BUNDLE_SIZE_LIMIT) {
      throw new ArchiveError(`The archive is over the ${BUNDLE_SIZE_LIMIT}-byte bundle limit.`);
    }
    files.set(path, fileOf(path, contents.slice()));
  }
  const paths = [...files.keys()];
  for (const path of paths) {
    const parent = paths.find((p) => path.startsWith(`${p}/`));
    if (parent) throw new ArchiveError(`${parent} is a file, but ${path} lies beneath it.`);
  }
  return paths.sort().map((p) => files.get(p)!);
}
