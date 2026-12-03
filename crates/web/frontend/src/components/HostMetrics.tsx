import {
  diskGraphs,
  FILESYSTEM_FREE,
  ingressGraphs,
  INODES_USED,
  LOAD,
  MEMORY,
  networkGraphs,
  PROCESSOR,
  SEEDLING_GRAPHS,
  SWAP,
} from "../lib/metricGraphs";
import { MetricGraph, PerLabelGraphs, useLabelValues } from "./MetricGraph";
import { MetricGroup } from "./MetricsSection";
import { OiErrorAlert } from "./OiErrorAlert";

const HOST_GRAPHS = [PROCESSOR, MEMORY, SWAP, LOAD, FILESYSTEM_FREE, INODES_USED];

function Hostname({ children }: { children: string }) {
  return <code style={{ fontFamily: "monospace", fontWeight: 400 }}>{children}</code>;
}

// The hostnames of site ingresses are those whose series carry no app.
function SiteIngressGroups() {
  const { values, error } = useLabelValues("ingress_requests_total", "hostname", {
    filter: (labels) => !labels.app,
  });
  if (error) return <OiErrorAlert error={error} />;
  return (
    <>
      {values?.map((hostname) => (
        <MetricGroup
          key={hostname}
          heading={
            <>
              Site ingress <Hostname>{hostname}</Hostname>
            </>
          }
        >
          {ingressGraphs(hostname).map((g) => (
            <MetricGraph key={g.title} {...g} />
          ))}
        </MetricGroup>
      ))}
    </>
  );
}

// spec: UI#operator-capabilities
/** The host page's graphs: the host's own, Seedling's, and each site
 *  ingress hostname's. */
export function HostMetrics() {
  return (
    <>
      <MetricGroup heading="Host">
        {HOST_GRAPHS.map((g) => (
          <MetricGraph key={g.title} {...g} />
        ))}
        <PerLabelGraphs metric="host_disk_read_bytes_total" label="device" render={diskGraphs} />
        <PerLabelGraphs
          metric="host_network_received_bytes_total"
          label="interface"
          render={networkGraphs}
        />
      </MetricGroup>
      <MetricGroup heading="Seedling">
        {SEEDLING_GRAPHS.map((g) => (
          <MetricGraph key={g.title} {...g} />
        ))}
      </MetricGroup>
      <SiteIngressGroups />
    </>
  );
}
