import { describe, expect, it } from "vitest";
import {
  definitionFields,
  draftForUpdate,
  draftOf,
  givesDefinition,
  isGithubFolderUrl,
  newBundle,
  referenceFor,
  splitReference,
} from "./definitionForms";
import type { DefinitionProvenance } from "./types";

const base = { content_hash: "sha256:a", seedling_versions: null, metadata: {} };
const files = [{ path: "app.seed.rhai", text: "app;" }];

describe("reference helpers", () => {
  it("splits a reference into repository and tag", () => {
    expect(splitReference("ghcr.io/o/d:1.2")).toEqual({ repository: "ghcr.io/o/d", tag: "1.2" });
    expect(splitReference("localhost:5000/o/d@sha256:ab")).toEqual({
      repository: "localhost:5000/o/d",
      tag: null,
    });
  });

  it("builds a reference from a tag or passes a complete one through", () => {
    expect(referenceFor("v2", "ghcr.io/o/d")).toBe("ghcr.io/o/d:v2");
    expect(referenceFor("quay.io/x/y:1", "ghcr.io/o/d")).toBe("quay.io/x/y:1");
    expect(referenceFor("v2", null)).toBeNull();
    expect(referenceFor("  ", "ghcr.io/o/d")).toBeNull();
  });
});

describe("isGithubFolderUrl", () => {
  // spec: WEB#github-folders
  it("takes the URLs the web interface takes", () => {
    expect(isGithubFolderUrl("https://github.com/o/r/tree/main")).toBe(true);
    expect(isGithubFolderUrl("https://github.com/o/r/tree/release/2/apps/web/")).toBe(true);
    for (const url of [
      "https://github.com/o/r",
      "https://github.com/o/r/blob/main/x",
      "https://gitlab.com/o/r/tree/main/x",
      "https://github.com/o/r/tree/main/../x",
      "https://github.com/o/r/tree/main/./x",
      "https://github.com/o/r/tree/main//x",
      "http://github.com/o/r/tree/main/x",
      "https://github.com/../x/tree/main/y",
      "https://github.com/o?x=1/r/tree/main/y",
    ]) {
      expect(isGithubFolderUrl(url), url).toBe(false);
    }
  });
});

describe("draftForUpdate", () => {
  // spec: UI#definition-forms
  it("opens on the form the current definition came from", () => {
    const fetched: DefinitionProvenance = {
      ...base,
      kind: "fetched",
      reference: "ghcr.io/o/d:1.2",
      digest: "sha256:b",
    };
    expect(draftForUpdate(fetched, files)).toMatchObject({ form: "reference", reference: "1.2", files });

    const github: DefinitionProvenance = {
      ...base,
      kind: "pushed",
      pushed_by: null,
      reported_origin: { url: "https://github.com/o/r/tree/main/x", revision: "abc" },
    };
    expect(draftForUpdate(github, files)).toMatchObject({
      form: "github",
      githubUrl: "https://github.com/o/r/tree/main/x",
    });

    const elsewhere: DefinitionProvenance = {
      ...github,
      reported_origin: { url: "https://gitlab.com/o/r/-/tree/main/x", revision: "abc" },
    };
    expect(draftForUpdate(elsewhere, files).form).toBe("editor");
    expect(draftForUpdate({ ...github, reported_origin: null }, files).form).toBe("editor");
  });
});

describe("givesDefinition", () => {
  it("counts nothing until the draft changes, and the editor's files only once they differ", () => {
    const opened = draftOf("editor", newBundle());
    expect(givesDefinition(opened, opened)).toBe(false);
    expect(givesDefinition({ ...opened }, opened)).toBe(false);
    expect(givesDefinition({ ...opened, files }, opened)).toBe(true);
    const reference = { ...draftOf("reference", files), reference: "1.2" };
    expect(givesDefinition(reference, reference, "ghcr.io/o/d")).toBe(false);
    expect(givesDefinition({ ...reference }, reference, "ghcr.io/o/d")).toBe(true);
    // A bare tag with no repository to complete it gives nothing to review.
    expect(givesDefinition({ ...reference }, reference)).toBe(false);
    expect(givesDefinition({ ...reference, reference: "ghcr.io/o/d:1.2" }, reference)).toBe(true);
    expect(givesDefinition({ ...opened, form: "github", githubUrl: "https://x" }, opened)).toBe(
      false,
    );
  });
});

describe("definitionFields", () => {
  it("records no origin for a proposed definition", () => {
    const definition = {
      kind: "bundle" as const,
      bundle: { "app.seed.rhai": "YQ==" },
      origin: { url: "https://github.com/o/r/tree/main/x", revision: "abc" },
    };
    expect(definitionFields(definition)).toEqual({
      bundle: definition.bundle,
      origin: definition.origin,
    });
    expect(definitionFields(definition, "proposed_")).toEqual({ proposed_bundle: definition.bundle });
  });
});
