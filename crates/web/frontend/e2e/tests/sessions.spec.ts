// The Auth page lists the connected clients. With the test browser navigating
// the SPA, our own WebTransport session populates the list, which doubles as
// evidence that OI requests proxied through WT carry the actor resolved at
// connect time.
//
// We don't try to verify the "Active operators" table here: it's driven
// by daemon-side events that carry an actor, and read-only navigation
// doesn't emit any. That'd need a write action, which we can't run
// without first installing a real app.
//
// spec: WEB#connected-clients
// spec: WEB#request-relay
// spec: WEB#session-establishment

import { expect, test } from "../test-fixtures";

test("auth shows our browser session with the dev actor", async ({ page, stack }) => {
  await page.goto(stack.baseUrl);
  await page.getByRole("link", { name: /\d+ open web sessions?/ }).click();
  await expect(page).toHaveURL(`${stack.baseUrl}/keys`);

  // Tests in the same worker share a stack, so previous test browsers
  // accumulate as web sessions: scope to the first match rather than asserting
  // uniqueness. The "User" cell renders actor_display, falling back to id/kind.
  // Under --dev-no-auth the display name is "dev".
  await expect(page.getByRole("heading", { name: /^Web sessions \(\d+\)$/ })).toBeVisible();
  await expect(page.getByRole("cell", { name: /^dev$/ }).first()).toBeVisible();
});
