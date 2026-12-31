import { createBrowserRouter, RouterProvider, type RouteObject } from "react-router-dom";
import ErrorPage from "./components/ErrorPage";
import { ProtectedRoute } from "./components/ProtectedRoute";
import { SafetyModeProvider } from "./components/SafetyModeProvider";
import { SessionProvider } from "./components/SessionProvider";
import About from "./routes/About";
import AppDetail from "./routes/AppDetail";
import Apps from "./routes/Apps";
import Backups from "./routes/Backups";
import Canopy from "./routes/Canopy";
import Certificates from "./routes/Certificates";
import CreateApp from "./routes/CreateApp";
import DnsProviders from "./routes/DnsProviders";
import EditTemplate from "./routes/EditTemplate";
import Events from "./routes/Events";
import Faults from "./routes/Faults";
import FindServices from "./routes/FindServices";
import Images from "./routes/Images";
import Host from "./routes/Host";
import InfraLogs from "./routes/InfraLogs";
import Infrastructure from "./routes/Infrastructure";
import Ingresses from "./routes/Ingresses";
import Keys from "./routes/Keys";
import Login from "./routes/Login";
import Logs from "./routes/Logs";
import Mesh from "./routes/Mesh";
import MeshConnections from "./routes/MeshConnections";
import Registries from "./routes/Registries";
import Postgres from "./routes/Postgres";
import NewTemplate from "./routes/NewTemplate";
import Restarts from "./routes/Restarts";
import Services from "./routes/Services";
import Shell from "./routes/Shell";
import TemplateDetail from "./routes/TemplateDetail";
import Templates from "./routes/Templates";
import TlsSettings from "./routes/TlsSettings";
import UpdateDefinition from "./routes/UpdateDefinition";
import Volumes from "./routes/Volumes";

export const routes: RouteObject[] = [
  { path: "/login", element: <Login />, errorElement: <ErrorPage /> },
  {
    element: <ProtectedRoute />,
    errorElement: <ErrorPage />,
    children: [
      { index: true, element: <Apps /> },
      { path: "apps/new", element: <CreateApp /> },
      { path: "apps/:name", element: <AppDetail /> },
      { path: "apps/:name/definition", element: <UpdateDefinition /> },
      { path: "templates", element: <Templates /> },
      { path: "templates/new", element: <NewTemplate /> },
      { path: "templates/:name", element: <TemplateDetail /> },
      { path: "templates/:name/edit", element: <EditTemplate /> },
      { path: "events", element: <Events /> },
      { path: "faults", element: <Faults /> },
      { path: "restarts", element: <Restarts /> },
      { path: "host", element: <Host /> },
      { path: "about", element: <About /> },
      { path: "volumes", element: <Volumes /> },
      { path: "services", element: <Services /> },
      { path: "ingresses", element: <Ingresses /> },
      { path: "certificates", element: <Certificates /> },
      { path: "mesh", element: <Mesh /> },
      { path: "mesh/connections", element: <MeshConnections /> },
      { path: "mesh/services", element: <FindServices /> },
      { path: "dns-providers", element: <DnsProviders /> },
      { path: "tls-settings", element: <TlsSettings /> },
      { path: "keys", element: <Keys /> },
      { path: "registries", element: <Registries /> },
      { path: "backups", element: <Backups /> },
      { path: "postgres", element: <Postgres /> },
      { path: "canopy", element: <Canopy /> },
      { path: "images", element: <Images /> },
      { path: "apps/:name/logs", element: <Logs /> },
      { path: "apps/:name/shell/:shellName", element: <Shell /> },
      { path: "infrastructure", element: <Infrastructure /> },
      { path: "infra/:component/logs", element: <InfraLogs /> },
    ],
  },
];

const router = createBrowserRouter(routes);

export default function App() {
  return (
    <SafetyModeProvider>
      <SessionProvider>
        <RouterProvider router={router} />
      </SessionProvider>
    </SafetyModeProvider>
  );
}
