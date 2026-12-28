import { Chip, Stack } from "@mui/material";
import { Link } from "react-router-dom";

/** The apps and site ingresses declaring a hostname. */
export function DeclaredBy({ apps, siteIngresses }: { apps: string[]; siteIngresses: string[] }) {
  return (
    <Stack direction="row" spacing={0.5} sx={{ flexWrap: "wrap", rowGap: 0.5 }}>
      {apps.map((app) => (
        <Chip
          key={`app:${app}`}
          label={app}
          size="small"
          variant="outlined"
          component={Link}
          to={`/apps/${app}`}
          clickable
        />
      ))}
      {siteIngresses.map((name) => (
        <Chip
          key={`site:${name}`}
          label={`site: ${name}`}
          size="small"
          variant="outlined"
          component={Link}
          to="/ingresses"
          clickable
        />
      ))}
    </Stack>
  );
}
