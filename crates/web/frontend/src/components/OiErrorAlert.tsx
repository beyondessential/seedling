import { Alert, Box } from "@mui/material";
import type { OiQueryError } from "../hooks/useOi";

const alertKeys = new WeakMap<OiQueryError, number>();
let nextKey = 0;

/** A different error object gets an alert of its own, so that one repeating the
 *  last one's message is still announced. */
function alertKey(error: OiQueryError): number {
  let key = alertKeys.get(error);
  if (key === undefined) {
    key = nextKey++;
    alertKeys.set(error, key);
  }
  return key;
}

export function OiErrorAlert({ error }: { error: OiQueryError }) {
  return (
    <Alert key={alertKey(error)} severity="error">
      <Box>
        [OI] {error.method}: {error.message}
      </Box>
      {error.stack && (
        <details style={{ marginTop: 4 }}>
          <summary style={{ cursor: "pointer", userSelect: "none" }}>Stack trace</summary>
          <pre style={{ margin: "4px 0 0", fontSize: "0.75rem", overflowX: "auto", whiteSpace: "pre-wrap" }}>
            {error.stack}
          </pre>
        </details>
      )}
    </Alert>
  );
}
