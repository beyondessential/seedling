import AddIcon from "@mui/icons-material/Add";
import CancelIcon from "@mui/icons-material/Cancel";
import EditIcon from "@mui/icons-material/Edit";
import { Button, TableCell, TableRow, Typography } from "@mui/material";
import { useState } from "react";
import { Link } from "react-router-dom";
import { useDialogAction } from "../../hooks/useDialogAction";
import { nameServiceTarget } from "../../lib/services";
import type { MeshExposedService, MeshNode } from "../../lib/types";
import { IconActionButton, OutlinedActionButton } from "../ActionButton";
import { ConfirmDialog } from "../ConfirmDialog";
import { CLOSES_AT_ONCE, ExposeDialog } from "./ExposeDialog";
import { mono, nameOf, TableSection } from "./nodes";

export function ConnectionLogButton() {
  return (
    <Button component={Link} to="/mesh/connections" variant="outlined" size="small">
      Connection log
    </Button>
  );
}

function FindServicesButton() {
  return (
    <Button component={Link} to="/mesh/services" variant="outlined" size="small">
      Find services
    </Button>
  );
}

function accessOf({ access, nodes }: MeshExposedService): string {
  if (access === "all") return "Every node";
  if (access === "hosts") return "Every server";
  return nodes.length > 0 ? nodes.map(nameOf).join(", ") : "No node";
}

// spec: UI#mesh
export function ExposedServices({
  services,
  nodes,
  alone,
  onChanged,
}: {
  /** `null` while they are not known. */
  services: MeshExposedService[] | null;
  nodes: MeshNode[];
  /** Whether the host is in a mesh of one. */
  alone: boolean;
  onChanged: () => void;
}) {
  const [editing, setEditing] = useState<MeshExposedService | "new" | null>(null);
  const stop = useDialogAction<string>(onChanged);
  return (
    <>
      <TableSection
        title="Exposed services"
        action={
          <>
            {!alone && <FindServicesButton />}
            <ConnectionLogButton />
            <OutlinedActionButton
              safety="write"
              size="small"
              startIcon={<AddIcon />}
              onClick={() => setEditing("new")}
            >
              Expose
            </OutlinedActionButton>
          </>
        }
        columns={["Name", "Port", "Target", "Access", "Compressed"]}
        lastWidth={100}
        empty={services ? "No exposed services." : ""}
      >
        {services?.map((service) => (
          <TableRow key={service.name}>
            <TableCell sx={mono}>{service.name}</TableCell>
            <TableCell sx={mono}>
              {service.port}/{service.protocol}
            </TableCell>
            <TableCell sx={mono}>
              {nameServiceTarget(service.target)}
              {service.target_port !== service.port && `:${service.target_port}`}
              {service.target_missing && (
                <Typography variant="caption" sx={{ display: "block", color: "warning.main" }}>
                  not found
                </Typography>
              )}
            </TableCell>
            <TableCell>{accessOf(service)}</TableCell>
            <TableCell>
              {service.compression !== null && (service.compression ? "Yes" : "No")}
            </TableCell>
            <TableCell align="right" sx={{ whiteSpace: "nowrap" }}>
              <IconActionButton
                safety="write"
                tooltip="Edit"
                aria-label={`Edit ${service.name}`}
                onClick={() => setEditing(service)}
              >
                <EditIcon fontSize="small" />
              </IconActionButton>
              <IconActionButton
                safety="dangerous"
                tooltip="Stop exposing"
                aria-label={`Stop exposing ${service.name}`}
                onClick={() => stop.open(service.name)}
              >
                <CancelIcon fontSize="small" />
              </IconActionButton>
            </TableCell>
          </TableRow>
        ))}
      </TableSection>
      {editing && (
        <ExposeDialog
          now={editing === "new" ? null : editing}
          nodes={nodes}
          onSaved={() => {
            setEditing(null);
            onChanged();
          }}
          onClose={() => setEditing(null)}
        />
      )}
      {stop.on !== null && (
        <ConfirmDialog
          title={`Stop exposing ${stop.on}?`}
          consequence={CLOSES_AT_ONCE}
          confirmLabel="Stop exposing"
          safety="dangerous"
          onConfirm={() => void stop.run("/mesh/services/unexpose", { name: stop.on })}
          {...stop.dialog}
        />
      )}
    </>
  );
}
