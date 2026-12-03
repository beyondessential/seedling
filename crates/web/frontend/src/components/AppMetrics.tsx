import { Typography } from "@mui/material";
import { ingressGraphs, resourceGraphs, volumeGraph } from "../lib/metricGraphs";
import type { AppResource } from "../lib/types";
import { MetricGraph } from "./MetricGraph";
import { MetricGroup } from "./MetricsSection";

function Identifier({ children }: { children: string }) {
  return <code style={{ fontFamily: "monospace", fontWeight: 400 }}>{children}</code>;
}

// spec: UI#operator-capabilities
/** An app's graphs: each Deployment and Job's resource use, each ingress
 *  hostname's traffic, and the use of its volumes. */
export function AppMetrics({ app, resources }: { app: string; resources: AppResource[] }) {
  const workloads = resources.filter((r) => r.type === "deployment" || r.type === "job");
  const hostnames = [
    ...new Set(
      resources.flatMap((r) => (r.def?.kind === "ingress" ? [r.def.hostname] : [])),
    ),
  ].sort();
  const hasVolume = resources.some((r) => r.def?.kind === "volume" && !r.def.tmpfs);

  if (workloads.length === 0 && hostnames.length === 0 && !hasVolume) {
    return (
      <Typography variant="body2" sx={{ color: "text.secondary" }}>
        This app has no workload, ingress or volume to graph.
      </Typography>
    );
  }

  return (
    <>
      {workloads.map((r) => (
        <MetricGroup
          key={`${r.type}/${r.name}`}
          heading={
            <>
              Resource <Identifier>{r.name}</Identifier>
            </>
          }
        >
          {resourceGraphs(app, `${r.type}/${r.name}`).map((g) => (
            <MetricGraph key={g.title} {...g} />
          ))}
        </MetricGroup>
      ))}
      {hostnames.map((hostname) => (
        <MetricGroup
          key={hostname}
          heading={
            <>
              Ingress <Identifier>{hostname}</Identifier>
            </>
          }
        >
          {ingressGraphs(hostname, app).map((g) => (
            <MetricGraph key={g.title} {...g} />
          ))}
        </MetricGroup>
      ))}
      {hasVolume && (
        <MetricGroup heading="Volumes">
          <MetricGraph {...volumeGraph(app)} />
        </MetricGroup>
      )}
    </>
  );
}
