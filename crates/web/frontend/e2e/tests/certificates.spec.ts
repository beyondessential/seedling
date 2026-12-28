// spec: UI#certificates
// spec: UI#operator-capabilities
// spec: TLS#conflicting-pins

import type { Page } from "@playwright/test";

import { enableWriteMode, expect, test } from "../test-fixtures";

async function choose(page: Page, field: string, option: string) {
  await page.getByRole("combobox", { name: field }).click();
  await page.getByRole("option", { name: option, exact: true }).click();
}

test("a site ingress is certified as its mode says, and refuses a contradictory policy", async ({
  page,
  stack,
}) => {
  const hostname = "legacy.example.org";
  await page.goto(`${stack.baseUrl}/ingresses`);
  await enableWriteMode(page);

  await page.getByRole("button", { name: "New ingress" }).click();
  await page.getByLabel("Name", { exact: true }).fill("legacy");
  await page.getByLabel("Hostname").fill(hostname);
  await choose(page, "TLS", "Internal CA");
  await page.getByRole("button", { name: "Create", exact: true }).click();

  const ingress = page.getByRole("row").filter({ hasText: hostname });
  await expect(ingress).toContainText("Internal CA");
  await ingress.getByRole("button", { name: "Attach forward or redirect" }).click();
  await page.getByLabel("Redirect to URL").check();
  await page.getByLabel("Redirect URL").fill("https://new.example.org");
  await page.getByRole("button", { name: "Attach", exact: true }).click();
  await expect(ingress).toContainText("443/http");

  await page.goto(`${stack.baseUrl}/certificates`);
  const domain = page.getByRole("row").filter({ hasText: hostname });
  await expect(domain).toContainText("Internal CA");
  await expect(domain).toContainText("Pinned by site ingress legacy");

  await page.getByRole("button", { name: "Bind domain" }).click();
  await page.getByLabel("Domain or wildcard").fill(hostname);
  await choose(page, "Strategy", "Canopy");
  await page.getByRole("dialog").getByRole("button", { name: "Save", exact: true }).click();
  await expect(page.getByRole("dialog").getByRole("alert")).toContainText("legacy");
});
