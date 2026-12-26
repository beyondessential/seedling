import { render, screen } from "@testing-library/react";
import { describe, expect, it } from "vitest";
import { OiErrorAlert } from "./OiErrorAlert";

describe("OiErrorAlert", () => {
  it("shows the method and message", () => {
    render(
      <OiErrorAlert error={{ method: "/apps/list", message: "boom" }} />,
    );
    expect(screen.getByText(/\[OI\]\s*\/apps\/list\s*:\s*boom/)).toBeTruthy();
    expect(screen.queryByText("Stack trace")).toBeNull();
  });

  it("shows a collapsible stack trace when present", () => {
    render(
      <OiErrorAlert
        error={{
          method: "/apps/list",
          message: "boom",
          stack: "at frame one\nat frame two",
        }}
      />,
    );
    expect(screen.getByText("Stack trace")).toBeTruthy();
    expect(screen.getByText(/at frame one/)).toBeTruthy();
  });

  it("gives a different error saying the same thing a fresh alert", () => {
    const first = { method: "/apps/list", message: "boom" };
    const view = render(<OiErrorAlert error={first} />);
    const alert = screen.getByRole("alert");
    view.rerender(<OiErrorAlert error={first} />);
    expect(screen.getByRole("alert")).toBe(alert);
    view.rerender(<OiErrorAlert error={{ ...first }} />);
    expect(screen.getByRole("alert")).not.toBe(alert);
  });
});
