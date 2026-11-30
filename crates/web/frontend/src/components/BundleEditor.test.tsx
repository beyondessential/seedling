import { fireEvent, render, screen, within } from "@testing-library/react";
import { useState } from "react";
import { describe, expect, it, vi } from "vitest";
import type { BundleFile } from "../lib/bundle";
import { BundleEditor } from "./BundleEditor";

vi.mock("@uiw/react-codemirror", () => ({
  default: ({ value, onChange }: { value: string; onChange?: (v: string) => void }) => (
    <textarea
      aria-label="script-editor"
      value={value}
      onChange={(e) => onChange?.(e.target.value)}
    />
  ),
}));

let latest: BundleFile[] = [];

function Harness({ initial }: { initial: BundleFile[] }) {
  const [files, setFiles] = useState(initial);
  latest = files;
  return <BundleEditor files={files} onChange={setFiles} />;
}

const files: BundleFile[] = [
  { path: "app.seed.rhai", text: "app;" },
  { path: "pages/500.html", text: "<p>" },
  { path: "logo.bin", bytes: new Uint8Array([0xff, 0xfe]) },
];

function listed(): string[] {
  return within(screen.getByRole("list", { name: "Bundle files" }))
    .getAllByRole("button")
    .map((b) => b.textContent ?? "");
}

describe("BundleEditor", () => {
  // spec: UI#bundle-editor
  it("lists the files by path and edits the one opened", () => {
    render(<Harness initial={files} />);
    expect(listed()).toEqual(["app.seed.rhai", "logo.bin", "pages/500.html"]);
    fireEvent.click(screen.getByRole("button", { name: "pages/500.html" }));
    fireEvent.change(screen.getByLabelText("script-editor"), { target: { value: "<h1>" } });
    expect(latest.find((f) => f.path === "pages/500.html")).toEqual({
      path: "pages/500.html",
      text: "<h1>",
    });
  });

  // spec: UI#bundle-editor
  it("shows a non-UTF-8 file without an editor and keeps its bytes", () => {
    render(<Harness initial={files} />);
    fireEvent.click(screen.getByRole("button", { name: "logo.bin" }));
    expect(screen.queryByLabelText("script-editor")).toBeNull();
    expect(screen.getByText(/isn't UTF-8 text/)).toBeTruthy();
    expect(latest.find((f) => f.path === "logo.bin")).toEqual(files[2]);
  });

  // spec: UI#bundle-editor
  it("adds a file under a normalised path and refuses one that clashes", () => {
    render(<Harness initial={files} />);
    fireEvent.click(screen.getByRole("button", { name: "New file" }));
    const path = screen.getByLabelText("Path");
    const add = () => screen.getByRole("button", { name: "Add" });
    for (const clash of ["./app.seed.rhai", "pages", "app.seed.rhai/x", "/abs", "."]) {
      fireEvent.change(path, { target: { value: clash } });
      expect(add().hasAttribute("disabled"), clash).toBe(true);
    }
    fireEvent.change(path, { target: { value: "pages/./404.html" } });
    fireEvent.click(add());
    expect(latest.map((f) => f.path)).toContain("pages/404.html");
  });

  // spec: UI#bundle-editor
  it("renames and deletes a file", () => {
    render(<Harness initial={files} />);
    fireEvent.click(screen.getByRole("button", { name: "pages/500.html" }));
    fireEvent.click(screen.getByRole("button", { name: "Rename pages/500.html" }));
    fireEvent.change(screen.getByLabelText("Path"), { target: { value: "errors/500.html" } });
    fireEvent.click(screen.getByRole("button", { name: "Rename" }));
    expect(latest.map((f) => f.path).sort()).toEqual([
      "app.seed.rhai",
      "errors/500.html",
      "logo.bin",
    ]);
    fireEvent.click(screen.getByRole("button", { name: "Delete errors/500.html" }));
    expect(latest.map((f) => f.path).sort()).toEqual(["app.seed.rhai", "logo.bin"]);
  });

  // spec: UI#bundle-editor
  it("adds a file uploaded from the operator's computer", async () => {
    render(<Harness initial={files} />);
    fireEvent.change(screen.getByLabelText("Upload a file into the bundle"), {
      target: { files: [new File(["body {}"], "site.css")] },
    });
    const path = (await screen.findByLabelText("Path")) as HTMLInputElement;
    expect(path.value).toBe("site.css");
    fireEvent.click(screen.getByRole("button", { name: "Add" }));
    expect(latest.find((f) => f.path === "site.css")).toEqual({ path: "site.css", text: "body {}" });
  });
});
