// spec: UI#infrastructure
// spec: STS#infrastructure-status

import { expect, test } from "../test-fixtures";

test("infrastructure lists every component, and leads to its logs", async ({ page, stack }) => {
  await page.goto(`${stack.baseUrl}/infrastructure`);
  for (const name of ["Proxy", "Resolver", "NAT64", "Daemon", "Web", "Mesh"]) {
    await expect(page.getByRole("cell", { name, exact: true })).toBeVisible();
  }
  for (const name of ["Daemon", "Web"]) {
    const row = page.getByRole("row").filter({ has: page.getByRole("cell", { name, exact: true }) });
    await expect(row).toContainText("running");
    await expect(row).toContainText(/Seedling \d+\.\d+\.\d+/);
    await expect(row).toContainText("ago");
  }
  await page.getByRole("button", { name: "View Proxy logs" }).click();
  await expect(page).toHaveURL(`${stack.baseUrl}/infra/proxy/logs`);
  await expect(page.getByRole("link", { name: "Infrastructure" })).toHaveAttribute(
    "aria-current",
    "page",
  );
});
