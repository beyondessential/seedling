// spec: UI#mesh

import type { Page } from "@playwright/test";

import { enableDangerousMode, enableWriteMode, expect, test } from "../test-fixtures";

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

const pick = async (page: Page, field: string, option: string | RegExp) => {
  await page.getByRole("combobox", { name: field, exact: true }).click();
  await page.getByRole("option", { name: option }).click();
};

// spec: UI#links-to-a-peers-service
// spec: UI#connection-log
test("a service is exposed, a peer's is linked, and connections are searched", async ({
  page,
  stack,
}) => {
  const addSiteService = async (name: string) => {
    await page.getByRole("button", { name: "New" }).click();
    const dialog = page.getByRole("dialog");
    await dialog.getByLabel("Name").fill(name);
    await dialog.getByRole("button", { name: "Create" }).click();
    await expect(dialog).toBeHidden();
    await page.getByRole("button", { name: "Add endpoint" }).last().click();
    return dialog;
  };

  await page.goto(`${stack.baseUrl}/mesh`);
  await enableWriteMode(page);
  // The stub of the mesh process takes any ticket that begins as its own do.
  await page.getByLabel("Ticket").fill("seedling-stub-ticket-0");
  await page.getByRole("button", { name: "Join", exact: true }).click();
  await page.getByRole("button", { name: "Close" }).click();
  await expect(page.getByRole("table", { name: "Host nodes" })).toBeVisible();

  await page.getByRole("link", { name: "Services", exact: true }).click();
  await expect(page.getByRole("heading", { name: "Services", exact: true })).toBeVisible();
  let endpoint = await addSiteService("archive");
  await endpoint.getByLabel("Service port").fill("80");
  await endpoint.getByLabel("Remote host").fill("192.0.2.4");
  await endpoint.getByLabel("Remote port").fill("8080");
  await endpoint.getByRole("button", { name: "Add endpoint" }).click();
  await expect(page.getByText("192.0.2.4:8080")).toBeVisible();

  endpoint = await addSiteService("central");
  await endpoint.getByRole("radio", { name: "Mesh node" }).check();
  await pick(page, "Node", /^Central /);
  await pick(page, "Service", /^tamanu-sync 8080\/tcp/);
  await endpoint.getByLabel("Service port").fill("80");
  await endpoint.getByRole("button", { name: "Add endpoint" }).click();
  await expect(endpoint).toBeHidden();
  await expect(page.getByRole("cell", { name: /^Central.*\.mesh\.internal:8080$/ })).toBeVisible();

  await page.getByRole("link", { name: "Mesh", exact: true }).click();
  await page.getByRole("button", { name: "Expose" }).click();
  const dialog = page.getByRole("dialog");
  await pick(page, "Target", "archive");
  await dialog.getByLabel("Name").fill("files");
  await dialog.getByRole("checkbox", { name: /Northern clinic/ }).check();
  await dialog.getByRole("button", { name: "Expose" }).click();
  const row = page.getByRole("table", { name: "Exposed services" }).getByRole("row").nth(1);
  await expect(row.getByRole("cell").first()).toHaveText("files");
  await expect(row).toContainText("80/tcp");
  await expect(row).toContainText("Northern clinic");

  await page.getByRole("link", { name: "Connection log" }).click();
  await expect(page).toHaveURL(/\/mesh\/connections$/);
  const log = page.getByRole("table", { name: "Connections" }).getByRole("row");
  await expect(log).toHaveCount(5);
  await expect(log.nth(1)).toContainText("open");
  await pick(page, "Node", /Northern clinic/);
  await expect(log).toHaveCount(3);
  await expect(log.nth(2)).toContainText("refused 14 times");
  const saved = page.waitForEvent("download");
  await page.getByRole("button", { name: "Export" }).click();
  expect((await saved).suggestedFilename()).toMatch(/^mesh-connections-.*\.csv$/);
});


/** Joins the stub's mesh where the stack is not in it already, since the
 *  tests of one file share a stack. */
const joinStub = async (page: Page) => {
  const ticket = page.getByLabel("Ticket");
  if (!(await ticket.isVisible())) return;
  await ticket.fill("seedling-stub-ticket-0");
  await page.getByRole("button", { name: "Join", exact: true }).click();
  await page.getByRole("button", { name: "Close" }).click();
};

// spec: UI#finding-services
test("services are found across the mesh, with who could not be asked", async ({ page, stack }) => {
  await page.goto(`${stack.baseUrl}/mesh`);
  await enableWriteMode(page);
  await expect(page.getByRole("heading", { name: "Mesh", exact: true })).toBeVisible();
  await expect(page.getByText("This host")).toBeVisible();
  await joinStub(page);
  await page.getByRole("link", { name: "Find services" }).click();
  await expect(page).toHaveURL(/\/mesh\/services$/);
  const rows = page.getByRole("table", { name: "Services" }).getByRole("row");
  // Two services on each of the three hosts that can be reached.
  await expect(rows).toHaveCount(7);
  await expect(page.getByRole("alert")).toContainText("Old server (dormant)");
  await pick(page, "Tags", "tamanu");
  await expect(rows).toHaveCount(4);
  await expect(rows.nth(1)).toContainText("tamanu-sync");
  await page.getByRole("checkbox", { name: "Include devices" }).check();
  await expect(rows).toHaveCount(4);
});

// spec: UI#mesh
test("a host relays for two nodes, under a limit the operator sets", async ({ page, stack }) => {
  await page.goto(`${stack.baseUrl}/mesh`);
  await enableWriteMode(page);
  await joinStub(page);

  await expect(page.getByText("On, 2.9 Mbit/s in use")).toBeVisible();
  const relayed = page.getByRole("table", { name: "Relaying for" }).getByRole("row");
  await expect(relayed.nth(1)).toContainText("2.9 Mbit/s");
  await expect(relayed.nth(2)).toContainText("backup");
  await expect(
    page.getByRole("table", { name: "Host nodes" }).getByRole("row").filter({ hasText: "via" }),
  ).toContainText("via Northern clinic");

  await page.getByRole("button", { name: "Edit relaying" }).click();
  const dialog = page.getByRole("dialog");
  // Turning relaying off is a dangerous action, where setting a limit is not.
  await expect(dialog.getByRole("button", { name: "Turn off" })).toBeDisabled();
  await dialog.getByLabel("Limit (Mbit/s)").fill("5");
  await dialog.getByRole("button", { name: "Save" }).click();
  await expect(dialog).toBeHidden();
  await expect(page.getByText("On, 2.9 of 5 Mbit/s in use")).toBeVisible();

  await enableDangerousMode(page);
  await page.getByRole("button", { name: "Edit relaying" }).click();
  await dialog.getByRole("button", { name: "Turn off" }).click();
  await expect(dialog.getByText(/no other path is cut off/)).toBeVisible();
  await dialog.getByRole("button", { name: "Turn off" }).click();
  await expect(dialog).toBeHidden();
  await expect(page.getByRole("table", { name: "Relaying for" })).toBeHidden();

  // Left as it was found, since the tests of one file share a stack.
  await page.getByRole("button", { name: "Turn on" }).click();
  await expect(page.getByText("On, 2.9 of 5 Mbit/s in use")).toBeVisible();
  await expect(page.getByRole("table", { name: "Relaying for" })).toBeVisible();
});

// spec: UI#a-host-nodes-addresses
test("a host left out for where its addresses lead is given one of them", async ({
  page,
  stack,
}) => {
  await page.goto(`${stack.baseUrl}/mesh`);
  await enableWriteMode(page);
  await joinStub(page);

  const warehouse = page
    .getByRole("table", { name: "Host nodes" })
    .getByRole("row")
    .filter({ hasText: "Warehouse" });
  const mark = warehouse.getByText("its addresses lead over a network the mesh doesn’t use by itself");
  await expect(mark).toBeVisible();
  await warehouse.getByRole("button", { name: "Add address for Warehouse…" }).click();
  const dialog = page.getByRole("dialog");
  await dialog.getByRole("button", { name: "Add 100.64.0.22" }).click();
  await dialog.getByRole("button", { name: "Save" }).click();
  await expect(dialog).toBeHidden();

  // One address is still left out.
  await expect(mark).toBeVisible();
  await warehouse.getByRole("button", { name: "Addresses for Warehouse…" }).click();
  await expect(dialog.getByRole("button", { name: "Take away 100.64.0.22" })).toBeVisible();
  await dialog.getByRole("button", { name: "Add 192.168.20.4" }).click();
  await dialog.getByLabel("Add an address or name").fill("warehouse.example:7000");
  await dialog.getByRole("button", { name: "Save" }).click();
  await expect(dialog).toBeHidden();
  await expect(mark).toBeHidden();

  await warehouse.getByRole("button", { name: "Addresses for Warehouse…" }).click();
  await expect(dialog.getByRole("listitem")).toHaveText([
    "100.64.0.22",
    "192.168.20.4",
    "warehouse.example:7000",
  ]);

  // Left as it was found, since the tests of one file share a stack.
  for (const address of ["100.64.0.22", "192.168.20.4", "warehouse.example:7000"]) {
    await dialog.getByRole("button", { name: `Take away ${address}` }).click();
  }
  await dialog.getByRole("button", { name: "Save" }).click();
  await expect(dialog).toBeHidden();
  await expect(mark).toBeVisible();
});
