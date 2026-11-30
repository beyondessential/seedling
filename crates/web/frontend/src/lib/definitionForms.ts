import { type BundleFile, DEFAULT_SCRIPT, filesToWire, sameFiles } from "./bundle";
import type { DefinitionProvenance } from "./types";

/** The forms the console takes a definition in. */
// spec: UI#definition-forms
export type DefinitionForm = "editor" | "archive" | "github" | "reference";

/** What the operator has given in each form, kept while they switch
 *  between forms. */
export interface DefinitionDraft {
  form: DefinitionForm;
  /** The bundle editor's files. */
  files: BundleFile[];
  /** The files read from a chosen archive, with its file name. */
  archive: { name: string; files: BundleFile[] } | null;
  githubUrl: string;
  /** A tag of the recorded repository, or a complete reference. */
  reference: string;
}

/** A definition ready to review and apply: the files to push, with the
 *  origin to report for them, or a reference for the daemon to fetch. */
export type ResolvedDefinition =
  | {
      kind: "bundle";
      bundle: Record<string, string>;
      origin: { url: string; revision: string } | null;
    }
  | { kind: "reference"; reference: string };

/** The bundle a new app or template starts with. */
// spec: UI#bundle-editor
export function newBundle(): BundleFile[] {
  return [{ path: DEFAULT_SCRIPT, text: "" }];
}

export function draftOf(form: DefinitionForm, files: BundleFile[]): DefinitionDraft {
  return { form, files, archive: null, githubUrl: "", reference: "" };
}

/** Whether `url` has the form of a GitHub URL naming a folder, as the web
 *  interface reads it: `https://github.com/<owner>/<repo>/tree/<rest>`, with
 *  an owner and repository of the characters GitHub allows, and no empty,
 *  `.` or `..` segment in the rest. */
// spec: WEB#github-folders
export function isGithubFolderUrl(url: string): boolean {
  const trimmed = url.trim();
  const path = trimmed.startsWith("https://github.com/")
    ? trimmed.slice("https://github.com/".length)
    : trimmed.startsWith("http://github.com/")
      ? trimmed.slice("http://github.com/".length)
      : null;
  if (path === null) return false;
  const [owner, repo, tree, ...rest] = path.replace(/\/+$/, "").split("/");
  const isName = (name: string | undefined) =>
    !!name && name !== "." && name !== ".." && /^[A-Za-z0-9._-]+$/.test(name);
  return (
    isName(owner) &&
    isName(repo) &&
    tree === "tree" &&
    rest.length > 0 &&
    rest.every((segment) => segment !== "" && segment !== "." && segment !== "..")
  );
}

/** Split a reference into its repository and its tag, if it names one. */
export function splitReference(reference: string): {
  repository: string;
  tag: string | null;
} {
  const name = reference.split("@")[0];
  const slash = name.lastIndexOf("/");
  const colon = name.lastIndexOf(":");
  if (colon > slash) {
    return { repository: name.slice(0, colon), tag: name.slice(colon + 1) };
  }
  return { repository: name, tag: null };
}

/** A tag picked from the list, or a complete reference typed in. */
export function referenceFor(input: string, repository: string | null): string | null {
  const trimmed = input.trim();
  if (!trimmed) return null;
  if (trimmed.includes("/")) return trimmed;
  return repository ? `${repository}:${trimmed}` : null;
}

/** The draft an update opens on: the form the current definition came from,
 *  with the editor holding its files either way. */
// spec: UI#definition-forms
export function draftForUpdate(
  provenance: DefinitionProvenance,
  files: BundleFile[],
): DefinitionDraft {
  if (provenance.kind === "fetched") {
    const { tag } = splitReference(provenance.reference);
    return { ...draftOf("reference", files), reference: tag ?? provenance.reference };
  }
  const origin = provenance.reported_origin?.url;
  if (origin && isGithubFolderUrl(origin)) {
    return { ...draftOf("github", files), githubUrl: origin };
  }
  return draftOf("editor", files);
}

/** Whether the draft gives a definition to send, against the draft the page
 *  opened with: nothing until the operator changes it, for the editor only
 *  files that differ from those it opened with, and for a reference only one
 *  complete with `repository`, the one the current definition was fetched
 *  from. */
export function givesDefinition(
  draft: DefinitionDraft,
  opened: DefinitionDraft,
  repository: string | null = null,
): boolean {
  if (draft === opened) return false;
  switch (draft.form) {
    case "editor":
      return !sameFiles(draft.files, opened.files);
    case "archive":
      return draft.archive !== null;
    case "github":
      return isGithubFolderUrl(draft.githubUrl);
    case "reference":
      // A bare tag needs a recorded repository to complete it.
      return referenceFor(draft.reference, repository) !== null;
  }
}

/** The editor's or the archive's files, as the definition to send, or null
 *  for a form that must be resolved elsewhere. */
export function localDefinition(draft: DefinitionDraft): ResolvedDefinition | null {
  if (draft.form === "editor") {
    // spec: UI#bundle-editor
    return { kind: "bundle", bundle: filesToWire(draft.files), origin: null };
  }
  if (draft.form === "archive" && draft.archive) {
    return { kind: "bundle", bundle: filesToWire(draft.archive.files), origin: null };
  }
  return null;
}

/** The request fields for a definition: as sent to create or update, or,
 *  with the `proposed_` prefix, to plan or discover against, which record
 *  no origin. */
export function definitionFields(
  definition: ResolvedDefinition,
  prefix: "" | "proposed_" = "",
): Record<string, unknown> {
  if (definition.kind === "reference") {
    return { [`${prefix}reference`]: definition.reference };
  }
  return {
    [`${prefix}bundle`]: definition.bundle,
    ...(prefix === "" && definition.origin ? { origin: definition.origin } : {}),
  };
}
