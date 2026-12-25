import ExpandMoreIcon from "@mui/icons-material/ExpandMore";
import { Box, ButtonBase, Typography } from "@mui/material";
import type { SxProps, Theme } from "@mui/material/styles";
import { type ReactNode, useId, useState } from "react";

// spec: UI#operator-capabilities
/** A page section the operator can collapse under its heading. Every section
 *  is expanded when the page loads. */
export function CollapsibleSection({
  title,
  action,
  hideActionWhenCollapsed = false,
  variant = "h6",
  onExpandedChange,
  sx,
  children,
}: {
  title: ReactNode;
  action?: ReactNode;
  hideActionWhenCollapsed?: boolean;
  variant?: "h6" | "subtitle1";
  /** Told when the operator opens or closes the section, for a section whose
   *  contents would otherwise keep working while nothing shows them. */
  onExpandedChange?: (expanded: boolean) => void;
  sx?: SxProps<Theme>;
  children: ReactNode;
}) {
  const [expanded, setExpanded] = useState(true);
  const bodyId = useId();
  const toggle = () => {
    const next = !expanded;
    setExpanded(next);
    onExpandedChange?.(next);
  };

  return (
    <Box sx={sx}>
      <Box
        sx={{
          mb: 1,
          display: "flex",
          alignItems: "center",
          justifyContent: "space-between",
          gap: 1,
          flexWrap: "wrap",
        }}
      >
        <Typography variant={variant} sx={variant === "subtitle1" ? { fontWeight: 600 } : undefined}>
          <ButtonBase
            onClick={toggle}
            aria-expanded={expanded}
            aria-controls={bodyId}
            sx={{
              font: "inherit",
              textAlign: "left",
              gap: 0.5,
              ml: -0.75,
              pl: 0.25,
              pr: 0.75,
              borderRadius: 1,
              "&:hover": { bgcolor: "action.hover" },
              "&.Mui-focusVisible": { outline: "2px solid", outlineColor: "primary.main" },
            }}
          >
            <ExpandMoreIcon
              fontSize="small"
              sx={{
                color: "action.active",
                transition: "transform 150ms",
                transform: expanded ? "none" : "rotate(-90deg)",
              }}
            />
            {title}
          </ButtonBase>
        </Typography>
        {(expanded || !hideActionWhenCollapsed) && action}
      </Box>
      <Box id={bodyId} hidden={!expanded}>
        {children}
      </Box>
    </Box>
  );
}
