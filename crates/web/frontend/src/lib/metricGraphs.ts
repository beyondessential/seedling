import type { ColorToken, SeriesSource } from "./metricData";
import type { MetricUnit } from "./metricUnits";

export interface GraphSpec {
  title: string;
  /** An identifier the graph is about, such as a device, set in monospace. */
  subject?: string;
  unit: MetricUnit;
  sources: SeriesSource[];
}

const CLASS_ORDER = ["1xx", "2xx", "3xx", "4xx", "5xx"];
const CLASS_COLORS: Record<string, ColorToken> = {
  "1xx": "neutral",
  "2xx": "success",
  "3xx": "info",
  "4xx": "warning",
  "5xx": "error",
};

const QUANTILE_ORDER = ["0.5", "0.95", "0.99"];
const QUANTILE_NAMES = { "0.5": "p50", "0.95": "p95", "0.99": "p99" };
const QUANTILE_COLORS: Record<string, ColorToken> = { "0.5": "q1", "0.95": "q2", "0.99": "q3" };

function pair(
  unit: MetricUnit,
  title: string,
  first: [string, string],
  second: [string, string],
  labels?: Record<string, string>,
  subject?: string,
): GraphSpec {
  return {
    title,
    subject,
    unit,
    sources: [
      { metric: first[0], labels, name: first[1], color: "s1" },
      { metric: second[0], labels, name: second[1], color: "s2" },
    ],
  };
}

// spec: MTR#host-metrics
export const PROCESSOR: GraphSpec = {
  title: "Processor",
  unit: "cores",
  sources: [
    {
      metric: "host_cpu_seconds_total",
      splitBy: "mode",
      filter: (l) => l.mode !== "idle",
      order: ["user", "system", "iowait", "steal", "nice", "irq", "softirq"],
      colors: {
        user: "s1",
        system: "s2",
        iowait: "s3",
        steal: "s4",
        nice: "s5",
        irq: "s6",
        softirq: "s7",
      },
    },
  ],
};

export const MEMORY: GraphSpec = {
  title: "Memory",
  unit: "bytes",
  sources: [
    { metric: "host_memory_used_bytes", name: "used", color: "s1" },
    { metric: "host_memory_cached_bytes", name: "cached", color: "s2" },
    { metric: "host_memory_total_bytes", name: "total", reference: true },
  ],
};

export const SWAP: GraphSpec = {
  title: "Swap",
  unit: "bytes",
  sources: [
    { metric: "host_swap_used_bytes", name: "used", color: "s1" },
    { metric: "host_swap_total_bytes", name: "total", reference: true },
  ],
};

export const LOAD: GraphSpec = {
  title: "Load",
  unit: "number",
  sources: [
    {
      metric: "host_load",
      splitBy: "period",
      order: ["1m", "5m", "15m"],
      colors: { "1m": "s1", "5m": "s2", "15m": "s3" },
    },
  ],
};

export const FILESYSTEM_FREE: GraphSpec = {
  title: "Filesystem free",
  unit: "bytes",
  sources: [{ metric: "host_filesystem_free_bytes", splitBy: "mountpoint", mono: true }],
};

export const INODES_USED: GraphSpec = {
  title: "Inodes used",
  unit: "count",
  sources: [{ metric: "host_filesystem_inodes_used", splitBy: "mountpoint", mono: true }],
};

export function diskGraphs(device: string): GraphSpec[] {
  const labels = { device };
  return [
    pair(
      "bytesPerSecond",
      "Disk throughput",
      ["host_disk_read_bytes_total", "read"],
      ["host_disk_written_bytes_total", "written"],
      labels,
      device,
    ),
    pair(
      "perSecond",
      "Disk operations",
      ["host_disk_reads_total", "reads"],
      ["host_disk_writes_total", "writes"],
      labels,
      device,
    ),
    {
      title: "Disk busy",
      subject: device,
      unit: "percent",
      sources: [{ metric: "host_disk_busy_seconds_total", labels, color: "s1" }],
    },
  ];
}

export function networkGraphs(iface: string): GraphSpec[] {
  return [
    pair(
      "bytesPerSecond",
      "Network",
      ["host_network_received_bytes_total", "received"],
      ["host_network_sent_bytes_total", "sent"],
      { interface: iface },
      iface,
    ),
  ];
}

// spec: MTR#seedling-metrics
function checksGraph(source: "host" | "seedling"): GraphSpec {
  return {
    title: source === "host" ? "Host checks" : "Seedling checks",
    unit: "count",
    sources: [
      {
        metric: "seedling_checks",
        labels: { source },
        splitBy: "result",
        order: ["passed", "warning", "failed", "broken", "skipped"],
        colors: {
          passed: "success",
          warning: "warning",
          failed: "error",
          broken: "s5",
          skipped: "neutral",
        },
      },
    ],
  };
}

export const SEEDLING_GRAPHS: GraphSpec[] = [
  checksGraph("host"),
  checksGraph("seedling"),
  {
    title: "Apps",
    unit: "count",
    sources: [
      {
        metric: "seedling_apps",
        splitBy: "status",
        order: [
          "running",
          "degraded",
          "faulted",
          "installing",
          "operating",
          "uninstalling",
          "awaiting_params",
          "not_installed",
        ],
        names: { awaiting_params: "awaiting params", not_installed: "not installed" },
        colors: {
          running: "success",
          degraded: "warning",
          faulted: "error",
          installing: "info",
          operating: "s1",
          uninstalling: "s5",
          awaiting_params: "warning",
          not_installed: "neutral",
        },
      },
    ],
  },
  {
    title: "Faults and operations",
    unit: "count",
    sources: [
      { metric: "seedling_active_faults", name: "active faults", color: "error" },
      { metric: "seedling_active_operations", name: "operations in progress", color: "info" },
    ],
  },
  {
    title: "Reconciliation",
    unit: "percent",
    sources: [{ metric: "seedling_reconcile_seconds_total", color: "s1" }],
  },
  {
    title: "Reconcile iterations",
    unit: "perSecond",
    sources: [{ metric: "seedling_reconcile_iterations_total", color: "s1" }],
  },
  {
    title: "Site volumes used",
    unit: "bytes",
    sources: [{ metric: "seedling_site_volume_used_bytes", splitBy: "volume", mono: true }],
  },
];

export const PROXY_GRAPHS: GraphSpec[] = [
  {
    title: "Requests",
    unit: "perSecond",
    sources: [
      {
        metric: "seedling_proxy_requests_total",
        splitBy: "class",
        order: CLASS_ORDER,
        colors: CLASS_COLORS,
      },
    ],
  },
  pair(
    "bytesPerSecond",
    "Traffic",
    ["seedling_proxy_received_bytes_total", "received"],
    ["seedling_proxy_sent_bytes_total", "sent"],
  ),
];

export const RESOLVER_GRAPHS: GraphSpec[] = [
  {
    title: "Queries",
    unit: "perSecond",
    sources: [
      {
        metric: "seedling_dns_queries_total",
        splitBy: "rcode",
        mono: true,
        order: ["NOERROR", "NXDOMAIN", "SERVFAIL", "REFUSED", "other"],
        colors: {
          NOERROR: "success",
          NXDOMAIN: "neutral",
          SERVFAIL: "error",
          REFUSED: "warning",
          other: "s5",
        },
      },
    ],
  },
  {
    title: "Latency",
    unit: "seconds",
    sources: [
      {
        metric: "seedling_dns_latency_seconds",
        splitBy: "quantile",
        order: QUANTILE_ORDER,
        names: QUANTILE_NAMES,
        colors: QUANTILE_COLORS,
      },
    ],
  },
  {
    title: "Cache hits",
    unit: "perSecond",
    sources: [{ metric: "seedling_dns_cache_hits_total", color: "s1" }],
  },
];

// spec: MTR#ingress-metrics
/** The graphs of one hostname's ingress traffic. `app` selects an app's
 *  series; a site ingress's have no app. */
export function ingressGraphs(hostname: string, app?: string): GraphSpec[] {
  const labels: Record<string, string> = app === undefined ? { hostname } : { hostname, app };
  const filter = app === undefined ? (l: Record<string, string>) => !l.app : undefined;
  return [
    {
      title: "Requests",
      unit: "perSecond",
      sources: [
        {
          metric: "ingress_requests_total",
          labels,
          filter,
          splitBy: "class",
          order: CLASS_ORDER,
          colors: CLASS_COLORS,
        },
      ],
    },
    {
      title: "Latency",
      unit: "seconds",
      sources: [
        {
          metric: "ingress_latency_seconds",
          labels,
          filter,
          splitBy: "quantile",
          order: QUANTILE_ORDER,
          names: QUANTILE_NAMES,
          colors: QUANTILE_COLORS,
        },
      ],
    },
  ];
}

// spec: MTR#app-metrics
/** The graphs of one resource of an app; `resource` is as a fault's
 *  `resource` names it, `<type>/<name>`. */
export function resourceGraphs(app: string, resource: string): GraphSpec[] {
  const labels = { app, resource };
  return [
    {
      title: "Processor",
      unit: "cores",
      sources: [{ metric: "app_cpu_seconds_total", labels, color: "s1" }],
    },
    {
      title: "Memory",
      unit: "bytes",
      sources: [{ metric: "app_memory_bytes", labels, color: "s1" }],
    },
    pair(
      "bytesPerSecond",
      "Storage",
      ["app_io_read_bytes_total", "read"],
      ["app_io_written_bytes_total", "written"],
      labels,
    ),
    pair(
      "bytesPerSecond",
      "Network",
      ["app_network_received_bytes_total", "received"],
      ["app_network_sent_bytes_total", "sent"],
      labels,
    ),
  ];
}

export function volumeGraph(app: string): GraphSpec {
  return {
    title: "Volume use",
    unit: "bytes",
    sources: [{ metric: "app_volume_used_bytes", labels: { app }, splitBy: "volume", mono: true }],
  };
}
