import { TextField, Typography } from "@mui/material";
import type { Ref } from "react";
import { mono, secondary } from "./nodes";

/** A fieldset with a caption for its legend and nothing drawn around it. */
export const plainFieldset = { border: 0, p: 0, m: 0, minWidth: 0 };

export const addressList = { listStyle: "none", p: 0, mt: 0.5, mb: 1.5 };

export function Legend({ children }: { children: string }) {
  return (
    <Typography component="legend" variant="caption" sx={{ ...secondary, p: 0 }}>
      {children}
    </Typography>
  );
}

/** The addresses and names in what an operator typed, of which there can be
 *  several. The server says which of them it does not take. */
// spec: UI#a-host-nodes-addresses
export function placesIn(text: string): string[] {
  return text.split(/[\s,]+/).filter(Boolean);
}

/** Takes an address or a DNS name, with or without a port. */
// spec: UI#a-host-nodes-addresses
export function PlaceField({
  value,
  onChange,
  inputRef,
}: {
  value: string;
  onChange: (value: string) => void;
  inputRef?: Ref<HTMLInputElement>;
}) {
  return (
    <TextField
      size="small"
      fullWidth
      placeholder="Add an address or name, such as central.example.org"
      value={value}
      onChange={(e) => onChange(e.target.value)}
      inputRef={inputRef}
      slotProps={{ htmlInput: { "aria-label": "Add an address or name", style: mono } }}
    />
  );
}
