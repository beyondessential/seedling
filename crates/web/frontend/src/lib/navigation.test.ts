import { matchRoutes } from "react-router-dom";
import { describe, expect, it } from "vitest";
import { routes } from "../App";
import { locate, NAVIGATION } from "./navigation";

const pages = NAVIGATION.flatMap((s) => s.pages);

describe("navigation", () => {
  // spec: UI#navigation
  it("lists the sections and pages in order", () => {
    expect(NAVIGATION.map((s) => [s.name, s.pages.map((p) => p.name)])).toEqual([
      ["Apps", ["Apps", "Images", "Postgres", "Restarts", "Templates"]],
      ["Logs", ["Events", "Faults"]],
      ["Network", ["Services", "Ingresses", "DNS names", "TLS certificates"]],
      ["Storage", ["Volumes", "Backups"]],
      [
        "System",
        [
          "Auth",
          "Canopy",
          "DNS providers",
          "Image registries",
          "Infrastructure",
          "Metrics",
          "TLS settings",
          "About",
        ],
      ],
    ]);
  });

  // spec: UI#navigation
  it("lists only pages there is a route to", () => {
    for (const page of pages) {
      expect(matchRoutes(routes, page.path), page.path).not.toBeNull();
      expect(locate(page.path)?.page).toBe(page);
    }
  });

  // spec: UI#navigation
  it("counts every view as one of the pages", () => {
    const views = routes.flatMap((r) => r.children ?? []);
    for (const view of views) {
      const path = `/${(view.path ?? "").replace(/:\w+/g, "x")}`;
      expect(locate(path), path).not.toBeNull();
    }
    expect(locate("/apps/shop/logs")?.page.name).toBe("Apps");
    expect(locate("/templates/web/edit")?.page.name).toBe("Templates");
    expect(locate("/infra/proxy/logs")?.page.name).toBe("Infrastructure");
    expect(locate("/nowhere")).toBeNull();
  });
});
