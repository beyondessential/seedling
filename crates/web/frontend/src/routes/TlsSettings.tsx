import RefreshIcon from "@mui/icons-material/Refresh";
import {
  Alert,
  Box,
  Button,
  Checkbox,
  CircularProgress,
  Dialog,
  DialogActions,
  DialogContent,
  DialogTitle,
  FormControlLabel,
  Paper,
  Stack,
  TextField,
  Typography,
} from "@mui/material";
import { useState } from "react";
import {
  IconActionButton,
  OutlinedActionButton,
  SolidActionButton,
} from "../components/ActionButton";
import { OiErrorAlert } from "../components/OiErrorAlert";
import { useOiQuery } from "../hooks/useOi";
import { useOiAction } from "../hooks/useOiAction";
import type { TlsSettings as Settings } from "../lib/types";

// spec: UI#certificates
export default function TlsSettings() {
  const { data: settings, loading, error, refetch } = useOiQuery<Settings>("/tls/settings/get", {});
  const [editing, setEditing] = useState(false);
  const [emailDraft, setEmailDraft] = useState("");
  const [profileDraft, setProfileDraft] = useState("");
  const [shortLived, setShortLived] = useState(false);
  const [saving, setSaving] = useState(false);
  const { execute, error: submitError, clearError } = useOiAction();

  const startEdit = () => {
    setEmailDraft(settings?.contact_email ?? "");
    const stored = settings?.cert_profile ?? "";
    setShortLived(stored === "shortlived");
    setProfileDraft(stored === "shortlived" ? "" : stored);
    clearError();
    setEditing(true);
  };

  const closeEdit = () => {
    clearError();
    setEditing(false);
  };

  const submit = async () => {
    setSaving(true);
    try {
      // Send both fields explicitly: contact_email is always present
      // (empty string clears), cert_profile is null when neither short-
      // lived is selected nor a custom profile is typed.
      const trimmedProfile = profileDraft.trim();
      const profile: string | null = shortLived
        ? "shortlived"
        : trimmedProfile.length > 0
          ? trimmedProfile
          : null;
      const result = await execute("/tls/settings/set", {
        contact_email: emailDraft.trim(),
        cert_profile: profile,
      });
      if (result !== null) {
        refetch();
        setEditing(false);
      }
    } finally {
      setSaving(false);
    }
  };

  const profileSummary = (() => {
    const p = settings?.cert_profile;
    if (!p) return "default (CA picks the profile, ~90 days at Let's Encrypt)";
    if (p === "shortlived") return "shortlived (~6-day certificates at Let's Encrypt)";
    return p;
  })();

  return (
    <Box sx={{ p: 3, maxWidth: 1100, mx: "auto" }}>
      <Box sx={{ display: "flex", alignItems: "center", mb: 2, gap: 1 }}>
        <Typography variant="h5" sx={{ flexGrow: 1 }}>
          TLS settings
        </Typography>
        <IconActionButton
          safety="read"
          tooltip="Refresh"
          onClick={refetch}
          disabled={loading}
        >
          <RefreshIcon />
        </IconActionButton>
      </Box>
      {error && <OiErrorAlert error={error} />}
      {!settings ? (loading && (
        // Don't render the Paper with defaulted-out values while
        // loading — an operator who lands here mid-fetch could mistake
        // an empty contact email and "default" cert profile for the
        // actually-stored state and start reconfiguring on top of it.
        <Box sx={{ display: "flex", alignItems: "center", gap: 1, color: "text.secondary" }}>
          <CircularProgress size={16} />
          <Typography variant="body2">Loading TLS settings…</Typography>
        </Box>
      )) : (
        <Paper variant="outlined" sx={{ p: 2 }}>
          <Stack
            direction="row"
            spacing={2}
            sx={{ alignItems: "flex-start", flexWrap: "wrap" }}
          >
            <Box sx={{ flexGrow: 1, minWidth: 240 }}>
              <Typography variant="caption" sx={{ color: "text.secondary" }}>
                ACME contact email
              </Typography>
              <Typography sx={{ fontFamily: "monospace" }}>
                {settings.contact_email
                  ? settings.contact_email
                  : <Box component="em" sx={{ color: "text.secondary" }}>not set</Box>}
              </Typography>
              <Typography variant="caption" sx={{ color: "text.secondary", mb: 1, display: "block" }}>
                Used by every ACME account registration. Required before the
                runtime can issue certificates against a public CA.
              </Typography>
              <Typography variant="caption" sx={{ color: "text.secondary" }}>
                Cert profile
              </Typography>
              <Typography sx={{ fontFamily: "monospace" }}>
                {profileSummary}
              </Typography>
            </Box>
            <OutlinedActionButton
              safety="write"
              size="small"
              onClick={startEdit}
              disabled={loading}
            >
              Edit
            </OutlinedActionButton>
          </Stack>
        </Paper>
      )}
      <Dialog open={editing} onClose={closeEdit} fullWidth maxWidth="sm">
        <DialogTitle>TLS settings</DialogTitle>
        <DialogContent>
          <Stack spacing={2} sx={{ mt: 1 }}>
            {submitError && (
              <Alert severity="error" onClose={clearError}>
                {submitError.message}
              </Alert>
            )}
            <TextField
              autoFocus
              label="Contact email"
              placeholder="ops@example.com"
              value={emailDraft}
              onChange={(e) => setEmailDraft(e.target.value)}
              fullWidth
              helperText="Leave blank to clear. Required before public-CA issuance."
            />
            <FormControlLabel
              control={
                <Checkbox
                  checked={shortLived}
                  onChange={(e) => {
                    setShortLived(e.target.checked);
                    if (e.target.checked) setProfileDraft("");
                  }}
                />
              }
              label="Use Let's Encrypt short-lived (~6-day) certificates"
            />
            <TextField
              label="Custom ACME profile (advanced)"
              placeholder="leave blank for the CA's default"
              value={profileDraft}
              onChange={(e) => setProfileDraft(e.target.value)}
              disabled={shortLived}
              fullWidth
              slotProps={{ htmlInput: { style: { fontFamily: "monospace" } } }}
              helperText={
                shortLived
                  ? "Disabled because the short-lived option above is selected."
                  : "Forwarded on every ACME order. Most operators want either the short-lived toggle or no profile at all."
              }
            />
          </Stack>
        </DialogContent>
        <DialogActions>
          <Button onClick={closeEdit} disabled={saving}>
            Cancel
          </Button>
          <SolidActionButton safety="write" onClick={submit} disabled={saving}>
            Save
          </SolidActionButton>
        </DialogActions>
      </Dialog>
    </Box>
  );
}
