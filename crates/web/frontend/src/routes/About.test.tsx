import { fireEvent, screen, within } from "@testing-library/react";
import { describe, expect, it } from "vitest";
import type { AboutResult } from "../lib/types";
import { renderWithSession } from "../test/harness";
import About from "./About";

const about: AboutResult = {
  version: "0.26.0",
  source: "https://github.com/beyondessential/seedling",
  publisher: "https://www.bes.au",
  notice: "Copyright © 2026 Beyond Essential Systems\n\nSeedling is free software.",
  licence: "GNU GENERAL PUBLIC LICENSE\nVersion 3",
  infrastructure: [
    {
      name: "CoreDNS",
      version: "1.12.1",
      licence: "Apache-2.0",
      address: "https://github.com/coredns/coredns",
    },
    {
      name: "PostgreSQL",
      version: null,
      licence: "PostgreSQL",
      address: "https://github.com/postgres/postgres",
    },
  ],
  listing: {
    packages: [
      {
        name: "ape",
        version: "1.0.0",
        licence: "MIT OR Apache-2.0",
        address: "https://github.com/a/ape",
        texts: [0, 1],
      },
      {
        name: "option-ext",
        version: "0.2.0",
        licence: "MPL-2.0",
        address: "https://github.com/soc/option-ext",
        texts: [2],
      },
    ],
    texts: ["The MIT text", "The Apache text", "The Mozilla text"],
  },
};

async function render(result: unknown = about) {
  renderWithSession(<About />, { fixtures: { "/about": result } });
  await screen.findByText("Licence", { selector: "h6" });
}

const names = () =>
  screen
    .getAllByRole("button", { name: /^Licence texts of/ })
    .map((b) => within(b.closest("tr")!).getAllByRole("cell")[0].textContent);

const linkTo = (name: string) => screen.getByRole("link", { name }).getAttribute("href");

// spec: UI#about
describe("About", () => {
  it("shows the version and links to the source and to BES", async () => {
    await render();
    expect(screen.getByText("0.26.0")).toBeTruthy();
    expect(linkTo("github.com/beyondessential/seedling")).toBe(about.source);
    expect(linkTo("Beyond Essential Systems")).toBe(about.publisher);
  });

  it("shows the licence notice, and the licence once opened", async () => {
    await render();
    expect(screen.getByText("Seedling is free software.")).toBeTruthy();
    expect(screen.queryByText(/GNU GENERAL PUBLIC LICENSE/)).toBeNull();
    fireEvent.click(screen.getByRole("button", { name: "GNU General Public License v3" }));
    expect(screen.getByText(/GNU GENERAL PUBLIC LICENSE/)).toBeTruthy();
  });

  // spec: LIC#infrastructure-software-credits
  it("credits the infrastructure software, and says where a version varies", async () => {
    await render();
    const table = within(screen.getByRole("table", { name: "Runs alongside Seedling" }));
    const rows = table
      .getAllByRole("row")
      .slice(1)
      .map((row) => within(row).getAllByRole("cell").map((cell) => cell.textContent));
    expect(rows).toEqual([
      ["CoreDNS", "1.12.1", "Apache-2.0"],
      ["PostgreSQL", "Varies", "PostgreSQL"],
    ]);
    expect(table.getByRole("link", { name: "CoreDNS" }).getAttribute("href")).toBe(
      "https://github.com/coredns/coredns",
    );
  });

  it("lists every package, and opens one to its address and texts", async () => {
    await render();
    expect(names()).toEqual(["ape", "option-ext"]);
    const button = screen.getByRole("button", { name: "Licence texts of ape 1.0.0" });
    fireEvent.click(button);
    expect(button.getAttribute("aria-expanded")).toBe("true");
    expect(linkTo("github.com/a/ape")).toBe("https://github.com/a/ape");
    expect(screen.getByText("The MIT text")).toBeTruthy();
    expect(screen.getByText("The Apache text")).toBeTruthy();
    expect(screen.queryByText("The Mozilla text")).toBeNull();
    fireEvent.click(button);
    expect(screen.queryByText("The MIT text")).toBeNull();
  });

  it("filters by name or licence and says how many match", async () => {
    await render();
    const filter = screen.getByRole("searchbox", { name: "Filter by name or licence" });
    expect(screen.getByText("2 packages")).toBeTruthy();
    fireEvent.change(filter, { target: { value: "mpl" } });
    expect(names()).toEqual(["option-ext"]);
    expect(screen.getByText("1 package")).toBeTruthy();
    fireEvent.change(filter, { target: { value: "APE" } });
    expect(names()).toEqual(["ape"]);
    fireEvent.change(filter, { target: { value: "zzz" } });
    expect(screen.getByText("No matching packages.")).toBeTruthy();
    expect(screen.getByText("0 packages")).toBeTruthy();
  });

  // spec: LIC#package-contents
  it("says when the build carries no listing, rather than showing none", async () => {
    await render({ ...about, listing: null });
    expect(screen.getByText("This build carries no package listing.")).toBeTruthy();
    expect(screen.queryByRole("searchbox")).toBeNull();
    expect(screen.queryByText("0 packages")).toBeNull();
  });

  it("shows a failed read as an error", async () => {
    renderWithSession(<About />, {
      fixtures: { "/about": { ok: false, error: { code: "boom", message: "no answer" } } },
    });
    expect(await screen.findByText(/no answer/)).toBeTruthy();
    expect(screen.queryByText("Third-party licences")).toBeNull();
  });
});
