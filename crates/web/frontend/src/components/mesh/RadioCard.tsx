import { Box, Radio, Typography } from "@mui/material";
import { useId } from "react";

interface Props {
  name: string;
  label: string;
  detail: string;
  checked: boolean;
  disabled?: boolean;
  onChoose: () => void;
}

/** One of a few choices, each with what it means under it. */
export function RadioCard({ name, label, detail, checked, disabled, onChoose }: Props) {
  const detailId = useId();
  return (
    <Box
      component="label"
      sx={{
        display: "flex",
        alignItems: "flex-start",
        gap: 1,
        p: 1.5,
        cursor: disabled ? "default" : "pointer",
        borderRadius: 1,
        outline: checked ? "2px solid" : "1px solid",
        outlineOffset: checked ? "-2px" : "-1px",
        outlineColor: checked ? "primary.main" : "divider",
      }}
    >
      <Radio
        size="small"
        name={name}
        checked={checked}
        disabled={disabled}
        onChange={onChoose}
        slotProps={{ input: { "aria-label": label, "aria-describedby": detailId } }}
        sx={{ p: 0 }}
      />
      <Typography component="span" variant="body2">
        {label}
        <Typography
          id={detailId}
          component="span"
          variant="caption"
          sx={{ display: "block", color: "text.secondary" }}
        >
          {detail}
        </Typography>
      </Typography>
    </Box>
  );
}
