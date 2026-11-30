import { useCallback } from "react";
import {
  type DefinitionDraft,
  type ResolvedDefinition,
  localDefinition,
  referenceFor,
} from "../lib/definitionForms";
import { useOiAction } from "./useOiAction";

interface GithubFolder {
  bundle: Record<string, string>;
  origin: { url: string; revision: string };
}

/** Turn a draft into the definition to review and apply, downloading a
 *  GitHub folder through the web interface. The result is kept by the
 *  caller and applied as it is, so what is applied is what was reviewed. */
// spec: UI#definition-forms
export function useResolveDefinition() {
  const { execute, loading, error, clearError } = useOiAction();
  const resolve = useCallback(
    async (
      draft: DefinitionDraft,
      repository: string | null,
    ): Promise<ResolvedDefinition | null> => {
      clearError();
      if (draft.form === "github") {
        const result = (await execute("/github/folder", {
          url: draft.githubUrl.trim(),
        })) as GithubFolder | null;
        return result && { kind: "bundle", bundle: result.bundle, origin: result.origin };
      }
      if (draft.form === "reference") {
        const reference = referenceFor(draft.reference, repository);
        return reference ? { kind: "reference", reference } : null;
      }
      return localDefinition(draft);
    },
    [execute, clearError],
  );
  return { resolve, resolving: loading, error };
}
