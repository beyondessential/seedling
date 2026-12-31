import CancelIcon from "@mui/icons-material/Cancel";
import { Box, Typography } from "@mui/material";
import { useRef, useState } from "react";
import { useOiAction } from "../../hooks/useOiAction";
import type { MeshNode } from "../../lib/types";
import { IconActionButton, PlainActionButton } from "../ActionButton";
import { ActionDialog } from "../ActionDialog";
import { addressList, Legend, PlaceField, placesIn, plainFieldset } from "./addresses";
import { mono, nameOf } from "./nodes";

const row = { display: "flex", alignItems: "center", gap: 1 };
const address = { ...mono, overflowWrap: "anywhere" };

/** Sets where else the host tries a node, as one list that takes the place of
 *  the one before. */
// spec: UI#a-host-nodes-addresses
// spec: MSHM#setting-a-peers-addresses
export function AddressesDialog({
  node,
  onSaved,
  onClose,
}: {
  node: MeshNode;
  onSaved: () => void;
  onClose: () => void;
}) {
  const { execute, loading, error } = useOiAction();
  const [given, setGiven] = useState(node.addresses);
  const [more, setMore] = useState("");
  const field = useRef<HTMLInputElement>(null);
  const leftOut = node.addresses_left_out.filter((at) => !given.includes(at));

  // The control that was pressed goes with its row, and focus would go too.
  const change = (addresses: string[]) => {
    setGiven(addresses);
    field.current?.focus();
  };
  const save = async () => {
    const result = await execute("/mesh/nodes/addresses", {
      node: node.node_id,
      addresses: [...given, ...placesIn(more)],
    });
    if (result !== null) onSaved();
  };

  return (
    <ActionDialog
      title={`Addresses for ${nameOf(node)}`}
      submitLabel="Save"
      safety="write"
      pt={0}
      loading={loading}
      error={error}
      onSubmit={() => void save()}
      onClose={onClose}
    >
      <Typography variant="body2">
        This server tries these for {nameOf(node)} whatever route they take.
      </Typography>
      <Box component="fieldset" sx={plainFieldset}>
        <Legend>Given</Legend>
        <Box component="ul" sx={addressList}>
          {given.map((at) => (
            <Box component="li" key={at} sx={{ ...row, justifyContent: "space-between" }}>
              <Typography variant="body2" component="span" sx={address}>
                {at}
              </Typography>
              <IconActionButton
                safety="write"
                tooltip="Take away"
                aria-label={`Take away ${at}`}
                disabled={loading}
                onClick={() => change(given.filter((other) => other !== at))}
              >
                <CancelIcon fontSize="small" />
              </IconActionButton>
            </Box>
          ))}
        </Box>
        <PlaceField value={more} onChange={setMore} inputRef={field} />
      </Box>
      {leftOut.length > 0 && (
        <Box component="fieldset" sx={plainFieldset}>
          <Legend>Left out, as the mesh doesn’t use their network by itself</Legend>
          <Box component="ul" sx={{ ...addressList, mb: 0 }}>
            {leftOut.map((at) => (
              <Box component="li" key={at} sx={row}>
                <Typography variant="body2" component="span" sx={address}>
                  {at}
                </Typography>
                <PlainActionButton
                  safety="write"
                  size="small"
                  aria-label={`Add ${at}`}
                  disabled={loading}
                  onClick={() => change([...given, at])}
                >
                  Add
                </PlainActionButton>
              </Box>
            ))}
          </Box>
        </Box>
      )}
    </ActionDialog>
  );
}
