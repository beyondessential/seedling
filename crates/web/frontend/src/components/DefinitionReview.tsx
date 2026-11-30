import { Box, Typography } from "@mui/material";
import type { ResolvedDefinition } from "../lib/definitionForms";

const mono = { fontFamily: "monospace" };

/** Where the definition about to be applied comes from: the GitHub folder
 *  and the commit it resolved to, or the reference to fetch. */
// spec: UI#definition-forms
export function DefinitionReview({ definition }: { definition: ResolvedDefinition }) {
  if (definition.kind === "reference") {
    return (
      <Typography variant="body2">
        Fetched from{" "}
        <Box component="span" sx={mono}>
          {definition.reference}
        </Box>
      </Typography>
    );
  }
  if (!definition.origin) return null;
  return (
    <Typography variant="body2">
      From{" "}
      <Box component="span" sx={{ ...mono, wordBreak: "break-all" }}>
        {definition.origin.url}
      </Box>{" "}
      at commit{" "}
      <Box component="span" sx={mono}>
        {definition.origin.revision}
      </Box>
    </Typography>
  );
}
