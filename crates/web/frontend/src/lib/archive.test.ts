import { describe, expect, it } from "vitest";
import { ArchiveError, readArchive } from "./archive";
import { PACKED } from "./archive.fixtures";
import { isText } from "./bundle";

interface Entry {
  name: string;
  type?: string;
  data?: string;
  prefix?: string;
}

function header(entry: Entry, size: number): Uint8Array<ArrayBuffer> {
  const block = new Uint8Array(512);
  const put = (s: string, at: number) => block.set(new TextEncoder().encode(s), at);
  put(entry.name, 0);
  put("0000644\0", 100);
  put("0000000\0", 108);
  put("0000000\0", 116);
  put(`${size.toString(8).padStart(11, "0")}\0`, 124);
  put("00000000000\0", 136);
  put(entry.type ?? "0", 156);
  put("ustar\0", 257);
  put("00", 263);
  if (entry.prefix) put(entry.prefix, 345);
  block.fill(0x20, 148, 156);
  const sum = block.reduce((a, b) => a + b, 0);
  put(`${sum.toString(8).padStart(6, "0")}\0 `, 148);
  return block;
}

async function archive(entries: Entry[]): Promise<Uint8Array<ArrayBuffer>> {
  const blocks: Uint8Array<ArrayBuffer>[] = [];
  for (const e of entries) {
    const data = new TextEncoder().encode(e.data ?? "") as Uint8Array<ArrayBuffer>;
    blocks.push(header(e, data.length));
    const padded = new Uint8Array(Math.ceil(data.length / 512) * 512);
    padded.set(data);
    blocks.push(padded);
  }
  blocks.push(new Uint8Array(1024));
  const gz = new ReadableStream<BufferSource>({
    start(controller) {
      for (const block of blocks) controller.enqueue(block);
      controller.close();
    },
  }).pipeThrough(new CompressionStream("gzip"));
  return new Uint8Array(await new Response(gz).arrayBuffer());
}

describe("readArchive", () => {
  // spec: UI#definition-forms
  it("reads an archive definition packing wrote, long paths and binary files included", async () => {
    const data = Uint8Array.from(atob(PACKED), (c) => c.charCodeAt(0));
    const files = await readArchive(data);
    expect(files.map((f) => f.path)).toEqual([
      "app.seed.rhai",
      "assets/a-rather-long-folder-name-that-keeps-going/and-another-equally-long-folder-name-beneath-it/page.html",
      "assets/blob.bin",
    ]);
    expect(files[0]).toEqual({ path: "app.seed.rhai", text: 'app.volume("pages");\n' });
    expect(isText(files[2])).toBe(false);
  });

  it("joins a ustar prefix to the name and skips directories", async () => {
    const files = await readArchive(
      await archive([
        { name: "pages/", type: "5" },
        { name: "500.html", prefix: "pages", data: "<p>" },
      ]),
    );
    expect(files).toEqual([{ path: "pages/500.html", text: "<p>" }]);
  });

  // spec: UI#definition-forms
  it("refuses a file that is not gzip-compressed", async () => {
    await expect(readArchive(new TextEncoder().encode("app.volume();"))).rejects.toThrow(
      /not a gzip-compressed tar archive/,
    );
  });

  // spec: UI#definition-forms
  it("refuses an entry other than a regular file or directory", async () => {
    await expect(
      readArchive(await archive([{ name: "app.seed.rhai", type: "2" }])),
    ).rejects.toThrow(/not a regular file or directory/);
  });

  it("refuses a path it would otherwise have to rewrite", async () => {
    for (const name of ["/etc/passwd", "../outside", "a/../../b"]) {
      await expect(readArchive(await archive([{ name, data: "x" }]))).rejects.toBeInstanceOf(
        ArchiveError,
      );
    }
  });

  it("refuses a path that appears twice once normalised", async () => {
    await expect(
      readArchive(
        await archive([
          { name: "a.rhai", data: "1" },
          { name: "./a.rhai", data: "2" },
        ]),
      ),
    ).rejects.toThrow(/appears twice/);
  });
});
