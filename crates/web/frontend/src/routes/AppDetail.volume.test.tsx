import { screen } from "@testing-library/react";
import { describe, expect, it } from "vitest";
import { renderWithSession } from "../test/harness";
import type { AppResource } from "../lib/types";
import { baseFixtures, dataVolume, makeDetail } from "./AppDetail.fixtures";
import AppDetail from "./AppDetail";

function mount(volume: AppResource) {
  return renderWithSession(<AppDetail />, {
    route: "/apps/myapp",
    path: "/apps/:name",
    fixtures: baseFixtures(makeDetail({ resources: [volume] })),
  });
}

describe("AppDetail volume owner", () => {
  it("shows a volume's owner when it is not root", async () => {
    mount({
      ...dataVolume,
      def: { ...dataVolume.def, owner: { uid: 10001, gid: 20 } } as AppResource["def"],
    });
    expect(await screen.findByText("owner 10001:20")).toBeTruthy();
  });

  it("leaves the owner out for a volume owned by root", async () => {
    mount(dataVolume);
    expect(await screen.findByText("persistent")).toBeTruthy();
    expect(screen.queryByText(/^owner /)).toBeNull();
  });
});
