import ContentCopyIcon from "@mui/icons-material/ContentCopy";
import { InputAdornment, TextField } from "@mui/material";
import { IconActionButton } from "./ActionButton";

/** A value to be read or copied, and not changed. */
export function CopyField({
  label,
  value,
  multiline,
}: {
  label: string;
  value: string;
  multiline?: boolean;
}) {
  const copy = () => {
    // The value stays on screen to select by hand if the clipboard refuses.
    navigator.clipboard.writeText(value).catch(() => undefined);
  };
  return (
    <TextField
      label={label}
      value={value}
      fullWidth
      multiline={multiline}
      minRows={multiline ? 4 : undefined}
      slotProps={{
        htmlInput: {
          readOnly: true,
          style: { fontFamily: "monospace", fontSize: multiline ? "0.75rem" : undefined },
        },
        input: {
          endAdornment: (
            <InputAdornment position="end" sx={multiline ? { alignSelf: "flex-start", mt: 1 } : undefined}>
              <IconActionButton
                safety="read"
                tooltip="Copy"
                aria-label={`Copy ${label.toLowerCase()}`}
                onClick={copy}
              >
                <ContentCopyIcon fontSize="small" />
              </IconActionButton>
            </InputAdornment>
          ),
        },
      }}
    />
  );
}
