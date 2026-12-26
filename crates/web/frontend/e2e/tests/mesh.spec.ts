// spec: UI#mesh

import { enableWriteMode, expect, test } from "../test-fixtures";

test("a new host is alone in its mesh, and gives out a ticket once", async ({ page, stack }) => {
  await page.goto(`${stack.baseUrl}/mesh`);
  await expect(page.getByRole("heading", { name: "Join with a ticket" })).toBeVisible();
  await enableWriteMode(page);
  await page.getByRole("button", { name: "New invite" }).click();
  const dialog = page.getByRole("dialog");
  await dialog.getByRole("radio", { name: "Host member" }).check();
  await dialog.getByRole("button", { name: "Create ticket" }).click();
  await expect(dialog.getByRole("heading", { name: "Ticket for a host member" })).toBeVisible();
  await expect(dialog.getByRole("textbox")).toHaveValue(/^seedling-/);
  await dialog.getByRole("button", { name: "Close" }).click();
  await expect(dialog).toBeHidden();
  await expect(page.getByRole("cell", { name: "Host member" })).toBeVisible();
});
