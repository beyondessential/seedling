// The Events page joins the history the daemon records to the feed relayed by
// the web interface, so these drive a real change through both.
//
// spec: UI#events-page
// spec: UI#event-feed
// spec: EVT#event-history

import { enableWriteMode, expect, test } from "../test-fixtures";

const row = "tbody tr";

test.describe("events", () => {
  test("lists a change as it happens and still has it after a reload", async ({ page, stack }) => {
    const name = `ev-${Date.now()}`;
    await page.goto(`${stack.baseUrl}/events`);
    await expect(page.getByRole("heading", { name: "Events", level: 5 })).toBeVisible();

    // A second tab makes the change, so the first hears of it by the feed.
    const other = await page.context().newPage();
    await other.goto(`${stack.baseUrl}/templates/new`);
    await enableWriteMode(other);
    await other.getByLabel("Template name").fill(name);
    await other.locator(".cm-content").fill('app.volume("data");');
    await other.getByRole("button", { name: /^Review/ }).click();
    await other.getByRole("button", { name: "Create template" }).click();
    await expect(other).toHaveURL(`${stack.baseUrl}/templates/${name}`);

    const created = page.locator(row, { hasText: name }).filter({ hasText: "Template Created" });
    await expect(created).toHaveCount(1);
    await expect(created).toContainText("dev");

    await page.reload();
    await expect(created).toHaveCount(1);

    await page.getByRole("searchbox", { name: "Search events" }).fill(name.toUpperCase());
    await expect(page.locator(row)).toHaveCount(1);
    await page.getByRole("button", { name: "Site" }).click();
    await expect(page.getByText("No events.")).toBeVisible();
  });

  test("shows web sessions only when asked for", async ({ page, stack }) => {
    await page.goto(`${stack.baseUrl}/events`);
    const sessions = page.locator(row, { hasText: "Web Session Started" });
    await expect(page.getByRole("button", { name: "Sessions", pressed: false })).toBeVisible();
    await expect(sessions).toHaveCount(0);
    await page.getByRole("button", { name: "Sessions" }).click();
    await expect(sessions.first()).toBeVisible();
  });
});
