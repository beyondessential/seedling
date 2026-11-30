import { describe, expect, it } from "vitest";
import {
  filesFromWire,
  filesToWire,
  isText,
  normalisePath,
  pathProblem,
  sameFiles,
  toBase64,
} from "./bundle";

describe("normalisePath", () => {
  // spec: UI#bundle-editor
  it("resolves . and .. lexically and drops empty segments", () => {
    expect(normalisePath("a/./b//c/../d")).toEqual({ path: "a/b/d" });
    expect(normalisePath("a/..")).toEqual({ path: "" });
  });

  // spec: UI#bundle-editor
  it("refuses an absolute path, one that climbs out, and a null character", () => {
    expect("error" in normalisePath("/a")).toBe(true);
    expect("error" in normalisePath("a/../../b")).toBe(true);
    expect("error" in normalisePath("a\0b")).toBe(true);
  });
});

describe("pathProblem", () => {
  const others = ["app.seed.rhai", "pages/500.html"];

  // spec: UI#bundle-editor
  it("accepts a new path beside the others", () => {
    expect(pathProblem("pages/404.html", others)).toBeNull();
  });

  // spec: UI#bundle-editor
  it("refuses the bundle root and a path another file has once normalised", () => {
    expect(pathProblem("./", others)).not.toBeNull();
    expect(pathProblem("pages/./500.html", others)).toMatch(/already exists/);
  });

  // spec: UI#bundle-editor
  it("refuses a path beneath a file or with a file beneath it", () => {
    expect(pathProblem("app.seed.rhai/x", others)).toMatch(/is a file/);
    expect(pathProblem("pages", others)).toMatch(/is a folder/);
  });
});

describe("wire form", () => {
  // spec: UI#bundle-editor
  it("keeps a non-UTF-8 file's bytes unchanged", () => {
    const wire = { "app.seed.rhai": btoa("let x = 1;"), "blob.bin": btoa("\xff\xfe") };
    const files = filesFromWire(wire);
    expect(files.map((f) => [f.path, isText(f)])).toEqual([
      ["app.seed.rhai", true],
      ["blob.bin", false],
    ]);
    expect(filesToWire(files)).toEqual(wire);
    expect(sameFiles(files, filesFromWire(wire))).toBe(true);
  });

  it("encodes a file larger than one chunk the same as byte by byte", () => {
    const bytes = new Uint8Array(100_000).map((_, i) => (i * 7) % 256);
    let binary = "";
    for (const byte of bytes) binary += String.fromCharCode(byte);
    expect(toBase64(bytes)).toBe(btoa(binary));
  });

  it("encodes text as UTF-8", () => {
    const files = [{ path: "a.rhai", text: "// é" }];
    expect(filesFromWire(filesToWire(files))).toEqual(files);
  });
});
