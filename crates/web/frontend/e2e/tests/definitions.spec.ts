// Registering and updating an app with a definition in each form the console
// takes locally: the bundle editor and an archive.
//
// spec: UI#definition-forms
// spec: UI#bundle-editor

import { PACKED } from "../../src/lib/archive.fixtures";
import { expect, test } from "../test-fixtures";

async function enableWriteMode(page: import("@playwright/test").Page) {
  await page.getByText("Read-only").first().click();
  await page.getByRole("menuitem", { name: /^Write/ }).click();
}

const SCRIPT = 'app.deployment("web").image("docker.io/library/nginx:1.29");';

test.describe("definitions", () => {
  test("an app registered from the editor with two files updates in the editor", async ({
    page,
    stack,
  }) => {
    await page.goto(`${stack.baseUrl}/apps/new`);
    await enableWriteMode(page);
    await page.getByLabel("App name").fill("two-files");
    await page.locator(".cm-content").fill(SCRIPT);
    await page.getByRole("button", { name: "New file" }).click();
    await page.getByLabel("Path").fill("pages/500.html");
    await page.getByRole("button", { name: "Add", exact: true }).click();
    await page.locator(".cm-content").fill("<h1>oops</h1>");
    await page.getByRole("button", { name: "Review & create" }).click();
    await expect(page.getByText("Review new app")).toBeVisible();
    await page.getByRole("button", { name: "Create app" }).click();
    await expect(page).toHaveURL(/\/apps\/two-files$/);

    await page.getByRole("button", { name: "Update definition" }).click();
    await expect(page).toHaveURL(/\/apps\/two-files\/definition$/);
    await expect(page.getByRole("button", { name: "Editor" })).toHaveAttribute(
      "aria-pressed",
      "true",
    );
    const files = page.getByRole("list", { name: "Bundle files" });
    await expect(files.getByRole("button", { name: "app.seed.rhai" })).toBeVisible();
    await expect(files.getByRole("button", { name: "pages/500.html" })).toBeVisible();
    await expect(page.getByRole("button", { name: "No changes" })).toBeDisabled();
  });

  test("an app registers from a definition archive", async ({ page, stack }) => {
    await page.goto(`${stack.baseUrl}/apps/new`);
    await enableWriteMode(page);
    await page.getByLabel("App name").fill("from-archive");
    await page.getByRole("button", { name: "Archive" }).click();
    await page.getByLabel("Definition archive").setInputFiles({
      name: "from-archive.tar.gz",
      mimeType: "application/gzip",
      buffer: Buffer.from(PACKED, "base64"),
    });
    await expect(page.getByText("assets/blob.bin")).toBeVisible();
    await page.getByRole("button", { name: "Review & create" }).click();
    await page.getByRole("button", { name: "Create app" }).click();
    await expect(page).toHaveURL(/\/apps\/from-archive$/);
  });
});
