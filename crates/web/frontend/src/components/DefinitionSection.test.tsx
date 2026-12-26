import { fireEvent, screen } from "@testing-library/react";
import { useLocation } from "react-router-dom";
import { describe, expect, it } from "vitest";
import type {
  DefinitionProvenance,
  FaultRecord,
  UnreadableDefinition,
} from "../lib/types";
import { renderWithSession } from "../test/harness";
import { DefinitionSection } from "./DefinitionSection";

const fetched: DefinitionProvenance = {
  kind: "fetched",
  reference: "ghcr.io/org/central-def:v2.11.3",
  digest: "sha256:4f1c9a02",
  content_hash: "sha256:aaaa",
  seedling_versions: ">=0.12",
  metadata: {},
};

const pushed: DefinitionProvenance = {
  kind: "pushed",
  pushed_by: { kind: "ctl", id: "fp1", display: "Alex" },
  reported_origin: {
    url: "https://github.com/org/repo/tree/main/deploy",
    revision: "3e1f2a9",
  },
  content_hash: "sha256:0d9e77b4",
  seedling_versions: null,
  metadata: {},
};

const moved: FaultRecord = {
  id: "f1",
  app: "central",
  kind: "definition_source_moved",
  timestamp: "2026-09-24T00:00:00Z",
  description:
    "ghcr.io/org/central-def:v2.11.3 now selects sha256:b73e, but the app runs sha256:4f1c9a02",
};

function mount(
  definition: DefinitionProvenance | UnreadableDefinition,
  faults: FaultRecord[] = [],
  fixtures: Record<string, unknown> = {},
  canopyType: string | null = null,
) {
  return renderWithSession(
    <DefinitionSection
      appName="central"
      definition={definition}
      canopyType={canopyType}
      faults={faults}
    />,
    { safetyMode: "write", fixtures },
  );
}


describe("DefinitionSection", () => {
  // spec: UI#app-definitions
  it("shows a fetched definition's reference and digest", () => {
    mount(fetched);
    expect(screen.getByText("ghcr.io/org/central-def:v2.11.3")).toBeTruthy();
    expect(screen.getByText("sha256:4f1c9a02")).toBeTruthy();
    expect(screen.getByText(">=0.12")).toBeTruthy();
  });

  // spec: UI#app-definitions
  it("shows each top-level metadata key, nested values as JSON", () => {
    mount({
      ...fetched,
      metadata: {
        version: "2.11.3",
        build: 42,
        stable: true,
        images: { tag: "v2.11.3" },
        arches: ["x86_64", "aarch64"],
      },
    });
    expect(screen.getByText("Metadata")).toBeTruthy();
    expect(screen.getByText("version: 2.11.3")).toBeTruthy();
    expect(screen.getByText("build: 42")).toBeTruthy();
    expect(screen.getByText("stable: true")).toBeTruthy();
    expect(screen.getByText('images: {"tag":"v2.11.3"}')).toBeTruthy();
    expect(screen.getByText('arches: ["x86_64","aarch64"]')).toBeTruthy();
  });

  // spec: UI#app-definitions
  it("shows no metadata row for an empty table", () => {
    mount(fetched);
    expect(screen.queryByText("Metadata")).toBeNull();
  });

  // spec: UI#app-status
  it("shows the Canopy type the definition declares", () => {
    mount(fetched, [], {}, "tamanu-central");
    expect(screen.getByText("Canopy type")).toBeTruthy();
    expect(screen.getByText("tamanu-central")).toBeTruthy();
  });

  // spec: UI#app-status
  it("shows no Canopy type row when the definition declares none", () => {
    mount(fetched);
    expect(screen.queryByText("Canopy type")).toBeNull();
  });

  // spec: UI#app-definitions
  it("shows a pushed definition's hash, pusher, and reported origin", () => {
    mount(pushed);
    expect(screen.getByText("Alex (ctl)")).toBeTruthy();
    expect(screen.getByText("sha256:0d9e77b4")).toBeTruthy();
    expect(screen.getByText("https://github.com/org/repo/tree/main/deploy")).toBeTruthy();
    expect(screen.getByText("(reported by client)")).toBeTruthy();
  });

  // spec: DEFN#provenance-reporting
  it("shows a built-in definition's Seedling version and hash", () => {
    mount({
      kind: "built_in",
      seedling_version: "0.15.0",
      content_hash: "sha256:51e3a0c2",
      seedling_versions: null,
      metadata: {},
    });
    expect(screen.getByText(/Built into Seedling/)).toBeTruthy();
    expect(screen.getByText("0.15.0")).toBeTruthy();
    expect(screen.getByText("sha256:51e3a0c2")).toBeTruthy();
    expect(screen.queryByText(/Pushed by/)).toBeNull();
  });

  // spec: UI#app-definitions
  // spec: APPS#unreadable-records
  it("says so where the definition could not be read", () => {
    mount({
      kind: "unreadable",
      error: "the app's definition could not be read: no bundle stored under sha256:aaaa",
    });
    expect(screen.getByText(/could not be read/)).toBeTruthy();
    expect(screen.queryByText("Content hash")).toBeNull();
    expect(screen.queryByText(/Pushed by/)).toBeNull();
  });

  // spec: UI#app-definitions
  it("flags a moved tag and offers it as the one to update to", () => {
    function LocationProbe() {
      const location = useLocation();
      return <span data-testid="location">{location.pathname + location.search}</span>;
    }
    renderWithSession(
      <>
        <DefinitionSection appName="central" definition={fetched} faults={[moved]} />
        <LocationProbe />
      </>,
      { safetyMode: "write" },
    );
    expect(screen.getByText(/now selects sha256:b73e/)).toBeTruthy();
    fireEvent.click(screen.getByRole("button", { name: "Review" }));
    expect(screen.getByTestId("location").textContent).toBe(
      `/apps/central/definition?reference=${encodeURIComponent("ghcr.io/org/central-def:v2.11.3")}`,
    );
  });
});
