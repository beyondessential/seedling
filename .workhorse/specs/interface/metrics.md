---
id: MTRM
---

# Metrics queries

Applies to the methods through which a [client](overview.md#client) reads the [metrics](../runtime/metrics.md) the runtime keeps.

## Metric listing

`/metrics/list` takes no parameters and returns `metrics`, an array of each metric the runtime samples, as an object with these members.

| member | type | meaning |
| --- | --- | --- |
| `name` | string | the metric's name |
| `kind` | string | `gauge` or `counter` |
| `description` | string | the metric's description |
| `labels` | array of strings | the metric's label keys |

## Range queries

`/metrics/query` takes these parameters.

| member | type | meaning |
| --- | --- | --- |
| `metric` | string | the name of the metric to read |
| `labels` | object | optional; label values to select series by, keyed by label key |
| `from` | string | the start of the range, as an [RFC 3339](https://www.rfc-editor.org/rfc/rfc3339) timestamp |
| `to` | string | optional; the end of the range, as an RFC 3339 timestamp, the time of the query when absent |
| `step` | integer | optional; the interval between points the client asks for, in seconds |

The server MUST refuse a query naming a metric it does not sample, a label key the metric does not have, or a range whose end is not after its start.
A query MUST return every series of the metric whose labels hold each value `labels` gives, including series with no point in the range.

The result has these members.

| member | type | meaning |
| --- | --- | --- |
| `metric` | string | the metric's name |
| `kind` | string | `gauge` or `counter` |
| `step` | integer | the interval between points, in seconds |
| `series` | array | each series, as an object with `labels`, its label values keyed by label key, and `points`, its points in time order |

The server MUST answer from the finest [resolution](../runtime/metrics.md#retention) still kept for the start of the range.
Where `step` is given and is longer than that resolution, the server MUST combine that resolution's points into intervals of the smallest multiple of it no shorter than `step`.
Where a series would then have more than 2000 points, the server MUST combine them into intervals of the smallest multiple that gives no more than 2000.
A combined point's minimum is the least of its points' minimums, its maximum the greatest of their maximums, and its mean the mean of their means, weighted by the samples each covers.

Each point is an object with `at`, the start of the interval it covers as an RFC 3339 timestamp, and `min`, `max` and `avg`.
For a gauge these are the least, greatest and mean of the samples in the interval.
For a counter they are the least, greatest and mean rate per second over the sampled intervals within it.
An interval with no sample MUST have no point, and MUST NOT be returned as a point of zero.
