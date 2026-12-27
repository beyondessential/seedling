export interface NavPage {
  name: string;
  path: string;
  /** The first path segment of each view reached from this page. */
  leadsTo?: string;
}

export interface NavSection {
  name: string;
  pages: NavPage[];
}

// spec: UI#navigation
export const NAVIGATION: NavSection[] = [
  {
    name: "Apps",
    pages: [
      { name: "Apps", path: "/", leadsTo: "apps" },
      { name: "Images", path: "/images" },
      { name: "Postgres", path: "/postgres" },
      { name: "Restarts", path: "/restarts" },
      { name: "Templates", path: "/templates" },
    ],
  },
  {
    name: "Logs",
    pages: [
      { name: "Events", path: "/events" },
      { name: "Faults", path: "/faults" },
    ],
  },
  {
    name: "Network",
    pages: [
      { name: "Services", path: "/services" },
      { name: "Ingresses", path: "/ingresses" },
      { name: "DNS names", path: "/dns-names" },
      { name: "TLS certificates", path: "/certificates" },
    ],
  },
  {
    name: "Storage",
    pages: [
      { name: "Volumes", path: "/volumes" },
      { name: "Backups", path: "/backups" },
    ],
  },
  {
    name: "System",
    pages: [
      { name: "Auth", path: "/keys" },
      { name: "Canopy", path: "/canopy" },
      { name: "DNS providers", path: "/dns-providers" },
      { name: "Image registries", path: "/registries" },
      { name: "Infrastructure", path: "/infrastructure", leadsTo: "infra" },
      { name: "Metrics", path: "/host" },
      { name: "TLS settings", path: "/tls-settings" },
      { name: "About", path: "/about" },
    ],
  },
];

/** The page a view belongs to, and the section that page is in. */
// spec: UI#navigation
export function locate(pathname: string): { section: NavSection; page: NavPage } | null {
  const segment = pathname.split("/")[1] ?? "";
  for (const section of NAVIGATION) {
    const page = section.pages.find((p) => p.path === `/${segment}` || p.leadsTo === segment);
    if (page) return { section, page };
  }
  return null;
}
