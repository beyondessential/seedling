import { fireEvent, render, screen } from "@testing-library/react";
import { describe, expect, it } from "vitest";
import { CollapsibleSection } from "./CollapsibleSection";

// spec: UI#operator-capabilities
describe("CollapsibleSection", () => {
  it("is expanded when it loads", () => {
    render(
      <CollapsibleSection title="Params" action={<button type="button">Act</button>}>
        <p>body</p>
      </CollapsibleSection>,
    );
    const toggle = screen.getByRole("button", { name: "Params" });
    expect(toggle.getAttribute("aria-expanded")).toBe("true");
    expect(screen.getByText("body").closest("[hidden]")).toBeNull();
  });

  it("collapses and expands under its heading", () => {
    render(
      <CollapsibleSection title="Params">
        <p>body</p>
      </CollapsibleSection>,
    );
    const toggle = screen.getByRole("button", { name: "Params" });
    fireEvent.click(toggle);
    expect(toggle.getAttribute("aria-expanded")).toBe("false");
    expect(screen.getByText("body").closest("[hidden]")).not.toBeNull();
    fireEvent.click(toggle);
    expect(toggle.getAttribute("aria-expanded")).toBe("true");
    expect(screen.getByText("body").closest("[hidden]")).toBeNull();
  });

  it("keeps its action while collapsed unless told to hide it", () => {
    const { rerender } = render(
      <CollapsibleSection title="A" action={<button type="button">Act</button>}>
        x
      </CollapsibleSection>,
    );
    fireEvent.click(screen.getByRole("button", { name: "A" }));
    expect(screen.getByRole("button", { name: "Act" })).toBeTruthy();

    rerender(
      <CollapsibleSection title="A" hideActionWhenCollapsed action={<button type="button">Act</button>}>
        x
      </CollapsibleSection>,
    );
    expect(screen.queryByRole("button", { name: "Act" })).toBeNull();
    fireEvent.click(screen.getByRole("button", { name: "A" }));
    expect(screen.getByRole("button", { name: "Act" })).toBeTruthy();
  });
});
