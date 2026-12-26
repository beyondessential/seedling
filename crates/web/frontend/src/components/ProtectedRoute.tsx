import { Box, CircularProgress } from "@mui/material";
import { useContext } from "react";
import { Navigate, Outlet } from "react-router-dom";
import { SessionContext } from "./SessionProvider";
import { ShellsSidebar } from "./ShellsSidebar";
import { Sidebar } from "./Sidebar";

export function ProtectedRoute() {
  const { session, probing, shellTabs } = useContext(SessionContext);
  if (probing) return <CircularProgress sx={{ m: 4 }} />;
  if (!session) return <Navigate to="/login" replace />;
  return (
    <Box sx={{ display: "flex", flexDirection: { xs: "column", md: "row" }, height: "100vh" }}>
      <Sidebar />
      <Box sx={{ display: "flex", flexGrow: 1, minWidth: 0, minHeight: 0 }}>
        {shellTabs.length > 0 && <ShellsSidebar />}
        <Box component="main" sx={{ flexGrow: 1, minWidth: 0, overflow: "auto" }}>
          <Outlet />
        </Box>
      </Box>
    </Box>
  );
}
