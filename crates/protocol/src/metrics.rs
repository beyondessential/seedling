//! The methods that read the metrics the runtime keeps.

use std::collections::BTreeMap;

use jiff::Timestamp;
use serde::{Deserialize, Serialize};

/// One metric the runtime samples.
// spec: MTRM#metric-listing
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MetricInfo {
    pub name: String,
    pub kind: String,
    pub description: String,
    pub labels: Vec<String>,
}

/// Result of `/metrics/list`.
// spec: MTRM#metric-listing
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MetricsList {
    pub metrics: Vec<MetricInfo>,
}

/// Parameters of `/metrics/query`.
// spec: MTRM#range-queries
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MetricsQuery {
    pub metric: String,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub labels: BTreeMap<String, String>,
    pub from: Timestamp,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub to: Option<Timestamp>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub step: Option<u64>,
}

/// One point of a series, covering the interval that starts at `at`.
// spec: MTRM#range-queries
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct MetricPoint {
    pub at: Timestamp,
    pub min: f64,
    pub max: f64,
    pub avg: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MetricSeries {
    pub labels: BTreeMap<String, String>,
    pub points: Vec<MetricPoint>,
}

/// Result of `/metrics/query`.
// spec: MTRM#range-queries
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MetricsResult {
    pub metric: String,
    pub kind: String,
    pub step: u64,
    pub series: Vec<MetricSeries>,
}
