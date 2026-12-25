// Visit each top-level page from the sidebar and verify the SPA renders its
// heading without surfacing a render error. Clicking through the sidebar
// rather than driving the URL directly also catches a link that leads to the
// wrong place.
//
// Each test verifies that the web interface provides the named page at the
// expected path; the spec items below cover broader management surfaces too,
// of which routing is one slice.
//
// spec: UI#navigation
// spec: UI#operator-capabilities
// spec: UI#images
// spec: UI#certificates
// spec: UI#volumes
// spec: UI#about

import { expect, test } from "../test-fixtures";
import { NAVIGATION } from "../../src/lib/navigation";

test.describe("navigation", () => {
  test("opens on Apps, with only its section open", async ({ page, stack }) => {
    await page.goto(stack.baseUrl);
    await expect(page.getByRole("heading", { name: "Apps", level: 5 })).toBeVisible();
    const nav = page.getByRole("navigation", { name: "Main" });
    await expect(nav.getByRole("button", { name: "Apps", expanded: true })).toBeVisible();
    await expect(nav.getByRole("button", { expanded: false })).toHaveCount(NAVIGATION.length - 1);
  });

  for (const section of NAVIGATION) {
    for (const { name, path } of section.pages) {
      test(`${section.name} leads to ${name} at ${path}`, async ({ page, stack }) => {
        await page.goto(`${stack.baseUrl}/about`);
        const nav = page.getByRole("navigation", { name: "Main" });
        const heading = nav.getByRole("button", { name: new RegExp(`^${section.name}\\b`) });
        await heading.waitFor();
        if ((await heading.getAttribute("aria-expanded")) === "false") await heading.click();
        const link = nav.getByRole("link", { name: new RegExp(`^${name}\\b`) });
        await link.click();
        await expect(page).toHaveURL(`${stack.baseUrl}${path}`);
        await expect(page.getByRole("heading", { name, exact: true, level: 5 })).toBeVisible();
        await expect(link).toHaveAttribute("aria-current", "page");
      });
    }
  }

  test("a narrow screen reaches the pages from a drawer that closes behind them", async ({
    page,
    stack,
  }) => {
    await page.setViewportSize({ width: 390, height: 844 });
    await page.goto(stack.baseUrl);
    await expect(page.getByRole("navigation", { name: "Main" })).toBeHidden();
    await page.getByRole("button", { name: "Open navigation" }).click();
    await page.getByRole("button", { name: /^Storage\b/ }).click();
    await page.getByRole("link", { name: /^Volumes\b/ }).click();
    await expect(page.getByRole("heading", { name: "Volumes", exact: true, level: 5 })).toBeVisible();
    await expect(page.getByRole("navigation", { name: "Main" })).toBeHidden();
  });

  test("server hostname appears in the page title", async ({ page, stack }) => {
    await page.goto(stack.baseUrl);
    // Title shape: "<hostname> · Seedling". Wait until the hostname has
    // arrived (replacing the bare "Seedling" placeholder).
    await expect.poll(async () => await page.title()).toMatch(/.+ · Seedling$/);
  });
});
