// SPDX-License-Identifier: GPL-3.0-or-later
//! Typed counters, resource identities, rate calculation, and source coverage.

use crate::options::Options;
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

pub const MAX_WARNINGS: usize = 200;
pub const MAX_ROWS: usize = 150_000;

#[derive(Clone, Copy, Debug)]
pub enum Value {
    Gauge(f64),
    Count(u64),
    Counter(u64),
}

impl Value {
    pub fn number(self) -> f64 {
        match self {
            Self::Gauge(n) => n,
            Self::Count(n) | Self::Counter(n) => n as f64,
        }
    }

    pub fn raw(self) -> String {
        match self {
            Self::Gauge(n) => format!("{n:.6}"),
            Self::Count(n) | Self::Counter(n) => n.to_string(),
        }
    }
}

#[derive(Debug)]
pub struct Row {
    pub section: &'static str,
    pub name: String,
    /// Stable counter identity, independent of the human-facing name.
    pub identity: String,
    pub group: Option<String>,
    pub values: BTreeMap<&'static str, Value>,
    pub rates: BTreeMap<&'static str, f64>,
    pub missing: BTreeSet<&'static str>,
}

impl Row {
    pub fn new(section: &'static str, name: impl Into<String>) -> Self {
        let name = name.into();
        Self {
            identity: name.clone(),
            group: None,
            section,
            name,
            values: BTreeMap::new(),
            rates: BTreeMap::new(),
            missing: BTreeSet::new(),
        }
    }

    pub fn identified(mut self, identity: impl Into<String>) -> Self {
        self.identity = identity.into();
        self
    }

    pub fn put(&mut self, field: &'static str, value: Value) {
        if value.number().is_finite() {
            self.values.insert(field, value);
            self.missing.remove(field);
        }
    }

    pub fn get(&self, field: &str) -> Option<f64> {
        self.values.get(field).map(|v| v.number())
    }

    pub fn counter(&self, field: &str) -> Option<u64> {
        match self.values.get(field) {
            Some(Value::Counter(n)) => Some(*n),
            _ => None,
        }
    }

    pub fn activity_rate(&self) -> Option<f64> {
        match self.section {
            "processes" => self.rates.get("cpu_ticks").copied(),
            "interrupts" => self.rates.get("events").copied(),
            "disks" => Some(self.rates.get("read_sectors")? + self.rates.get("write_sectors")?),
            "cgroups" => self.rates.get("cpu_us").copied(),
            _ => None,
        }
    }

    pub fn score(&self) -> f64 {
        self.activity_rate().unwrap_or_else(|| match self.section {
            "processes" => self.get("rss_kib").unwrap_or(0.0),
            "interrupts" => self.get("events").unwrap_or(0.0),
            "disks" => {
                self.get("read_sectors").unwrap_or(0.0) + self.get("write_sectors").unwrap_or(0.0)
            }
            "cgroups" => self.get("memory_bytes").unwrap_or(0.0),
            _ => 0.0,
        })
    }

    pub fn compare_activity(&self, other: &Self) -> std::cmp::Ordering {
        self.activity_rate()
            .is_some()
            .cmp(&other.activity_rate().is_some())
            .then_with(|| self.score().total_cmp(&other.score()))
    }
}

#[derive(Default, Debug)]
pub struct Coverage {
    pub rows: usize,
    pub metrics: usize,
    pub warnings: usize,
    pub optional_missing: usize,
}

impl Coverage {
    pub fn state(&self) -> &'static str {
        if self.rows == 0 {
            "unavailable"
        } else if self.warnings != 0 {
            "partial"
        } else {
            "complete"
        }
    }
}

pub struct Sample {
    pub time: u64,
    pub at: Instant,
    pub rows: Vec<Row>,
    pub warnings: Vec<String>,
    pub warning_count: usize,
    pub alerts: Vec<String>,
    pub coverage: BTreeMap<&'static str, Coverage>,
    pub boot_id: Option<String>,
    pub proc_scope: &'static str,
    pub cgroup_scope: &'static str,
    pub sys_scope: &'static str,
    pub elapsed: Option<f64>,
    pub collection_ms: u128,
    pub rate_state: &'static str,
    pub rate_gaps: usize,
    pub non_monotonic: usize,
    limited_sections: BTreeSet<&'static str>,
}

impl Sample {
    pub fn new() -> Self {
        Self {
            time: SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_millis() as u64,
            at: Instant::now(),
            rows: Vec::new(),
            warnings: Vec::new(),
            warning_count: 0,
            alerts: Vec::new(),
            coverage: BTreeMap::new(),
            boot_id: None,
            proc_scope: "not_requested",
            cgroup_scope: "not_requested",
            sys_scope: "not_requested",
            elapsed: None,
            collection_ms: 0,
            rate_state: "first_sample",
            rate_gaps: 0,
            non_monotonic: 0,
            limited_sections: BTreeSet::new(),
        }
    }

    pub fn begin(&mut self, section: &'static str) {
        self.coverage.entry(section).or_default();
    }

    pub fn warn(&mut self, section: &'static str, message: impl Into<String>) {
        self.coverage.entry(section).or_default().warnings += 1;
        self.diagnostic(format!("{section}: {}", message.into()));
    }

    pub fn diagnostic(&mut self, message: impl Into<String>) {
        self.warning_count += 1;
        if self.warnings.len() < MAX_WARNINGS {
            self.warnings.push(message.into());
        }
    }

    pub fn optional_missing(&mut self, section: &'static str, count: usize) {
        self.coverage.entry(section).or_default().optional_missing += count;
    }

    pub fn push(&mut self, row: Row) {
        // Record omitted optional fields even when no metrics were available.
        self.optional_missing(row.section, row.missing.len());
        if row.values.is_empty() {
            return;
        }
        if self.rows.len() >= MAX_ROWS {
            if self.limited_sections.insert(row.section) {
                self.warn(
                    row.section,
                    "sample row limit reached; remaining rows omitted",
                );
            }
            return;
        }
        self.rows.push(row);
    }

    pub fn finish(&mut self) {
        // Neither the rate baseline nor an exporter may silently overwrite
        // duplicate resource identities. Drop all ambiguous rows.
        let mut counts = BTreeMap::new();
        for row in &self.rows {
            *counts
                .entry((row.section, row.identity.clone()))
                .or_insert(0usize) += 1;
        }
        for ((section, id), count) in &counts {
            if *count > 1 {
                self.warn(
                    section,
                    format!("duplicate identity {id:?}; {count} ambiguous rows omitted"),
                );
            }
        }
        self.rows
            .retain(|row| counts[&(row.section, row.identity.clone())] == 1);
        self.rows.sort_by(|a, b| {
            a.section
                .cmp(b.section)
                .then_with(|| a.name.cmp(&b.name))
                .then_with(|| a.identity.cmp(&b.identity))
        });
        for row in &self.rows {
            let coverage = self.coverage.entry(row.section).or_default();
            coverage.rows += 1;
            coverage.metrics += row.values.len();
        }
        self.collection_ms = self.at.elapsed().as_millis();
    }

    pub fn state(&self) -> &'static str {
        if self.rows.is_empty() {
            "unavailable"
        } else if self.coverage.values().any(|x| x.state() != "complete") {
            "partial"
        } else {
            "complete"
        }
    }

    /// Compare only equal identities. Discard monotonic deltas across a
    /// changed boot ID, reset or uncertainty in CPU topology/component totals.
    pub fn compare(&mut self, previous: &Self) {
        let seconds = self
            .at
            .checked_duration_since(previous.at)
            .map(|n| n.as_secs_f64())
            .unwrap_or(0.0);
        if seconds <= 0.0 {
            self.rate_state = "invalid_interval";
            return;
        }
        self.elapsed = Some(seconds);
        if self.boot_id != previous.boot_id {
            self.rate_state = "boot_identity_changed";
            self.diagnostic("boot identity changed or became unavailable; rates suppressed");
            return;
        }
        self.rate_state = if self.boot_id.is_some() {
            "compared"
        } else {
            "compared_boot_unverified"
        };
        let old: BTreeMap<_, _> = previous
            .rows
            .iter()
            .map(|r| ((r.section, r.identity.as_str()), r))
            .collect();
        for row in &mut self.rows {
            let counters = row.values.values().any(|v| matches!(v, Value::Counter(_)));
            let Some(before) = old.get(&(row.section, row.identity.as_str())) else {
                if counters {
                    self.rate_gaps += 1;
                }
                continue;
            };
            // CPU aggregate sums can increase even when one component has
            // decreased (notably iowait or hotplug). Ratios then have no
            // trustworthy denominator for that interval.
            let cpu = row.section == "scheduler" && row.name == "cpu";
            if cpu && row.identity == "cpu:topology-unverified" {
                self.rate_gaps += 1;
                continue;
            }
            if cpu && !cpu_counters_compatible(row, before) {
                self.rate_gaps += 1;
                self.non_monotonic += 1;
                continue;
            }
            for (&key, value) in &row.values {
                if let Value::Counter(n) = value {
                    match before.counter(key).and_then(|p| n.checked_sub(p)) {
                        Some(delta) => {
                            row.rates.insert(key, delta as f64 / seconds);
                        }
                        None => {
                            self.rate_gaps += 1;
                            if before.counter(key).is_some() {
                                self.non_monotonic += 1;
                            }
                        }
                    }
                }
            }
            derive(row, before);
        }
    }

    pub fn analyze(&mut self, opt: &Options) {
        for row in &self.rows {
            for field in ["oom_kills", "memory_oom_kills"] {
                if row.rates.get(field).is_some_and(|rate| *rate > 0.0) {
                    self.alerts.push(format!(
                        "{} {} {field}: new OOM kill activity",
                        row.section, row.name
                    ));
                }
            }
            for (field, threshold) in [
                ("busy_pct", opt.cpu_warn),
                ("unavailable_pct", opt.memory_warn),
                ("avg10_pct", opt.psi_warn),
            ] {
                if field == "avg10_pct" && !row.name.ends_with("/some") {
                    continue;
                }
                if let Some(n) = row.get(field) {
                    if n >= threshold {
                        self.alerts.push(format!(
                            "{} {} {field} {n:.1}% >= {threshold:.1}%",
                            row.section, row.name
                        ));
                    }
                }
            }
        }
    }
}

const CPU_COMPONENTS: &[&str] = &[
    "user_ticks",
    "nice_ticks",
    "system_ticks",
    "idle_ticks",
    "iowait_ticks",
    "irq_ticks",
    "softirq_ticks",
    "steal_ticks",
    "total_ticks",
    "busy_ticks",
];

fn cpu_counters_compatible(row: &Row, old: &Row) -> bool {
    CPU_COMPONENTS
        .iter()
        .all(|field| match (row.counter(field), old.counter(field)) {
            (Some(a), Some(b)) => a >= b,
            (None, None) => true,
            _ => false,
        })
}

fn derive(row: &mut Row, previous: &Row) {
    let rate = |key| row.rates.get(key).copied();
    let mut measurements = Vec::new();
    if row.section == "scheduler" && row.name == "cpu" {
        if let (Some(busy), Some(total)) = (rate("busy_ticks"), rate("total_ticks")) {
            if total > 0.0 && busy <= total {
                measurements.push(("busy_pct", 100.0 * busy / total));
            }
        }
        if let Some(total) = rate("total_ticks").filter(|v| *v > 0.0) {
            for (raw, name) in [
                ("user_ticks", "user_pct"),
                ("nice_ticks", "nice_pct"),
                ("system_ticks", "system_pct"),
                ("idle_ticks", "idle_pct"),
                ("iowait_ticks", "iowait_pct"),
                ("irq_ticks", "irq_pct"),
                ("softirq_ticks", "softirq_pct"),
                ("steal_ticks", "steal_pct"),
            ] {
                if let Some(value) = rate(raw).filter(|v| *v <= total) {
                    measurements.push((name, 100.0 * value / total));
                }
            }
        }
    }
    if row.section == "disks" {
        if let Some(ms) = rate("io_ms") {
            let pct = ms / 10.0;
            if pct <= 100.0 {
                measurements.push(("io_busy_pct", pct));
            }
        }
        for (time, requests, field) in [
            ("read_ms", "reads", "avg_read_ms"),
            ("write_ms", "writes", "avg_write_ms"),
        ] {
            if let (Some(ms), Some(count)) = (rate(time), rate(requests).filter(|v| *v > 0.0)) {
                measurements.push((field, ms / count));
            }
        }
    }
    if row.section == "cgroups" {
        if let Some(usage) = rate("cpu_us") {
            measurements.push(("cpu_cores", usage / 1_000_000.0));
            if let Some(quota) = row
                .get("quota_cores")
                .filter(|v| *v > 0.0 && previous.get("quota_cores") == Some(*v))
            {
                measurements.push(("quota_util_pct", 100.0 * usage / 1_000_000.0 / quota));
            }
        }
    }
    if let Some(stall) = rate("stall_us").filter(|v| *v <= 1_000_000.0) {
        measurements.push(("stall_interval_pct", stall / 10_000.0));
    }
    if row.section == "memory" && row.name == "reclaim" {
        for (scanned, reclaimed, field) in [
            ("scan_direct", "steal_direct", "direct_reclaim_pct"),
            ("scan_kswapd", "steal_kswapd", "kswapd_reclaim_pct"),
        ] {
            if let (Some(scan), Some(steal)) = (rate(scanned).filter(|v| *v > 0.0), rate(reclaimed))
            {
                if steal <= scan {
                    measurements.push((field, 100.0 * steal / scan));
                }
            }
        }
    }
    for (field, value) in measurements {
        row.put(field, Value::Gauge(value));
    }
}

pub type History = VecDeque<BTreeMap<String, f64>>;

pub fn remember(history: &mut History, sample: &Sample, limit: usize) {
    let mut point = BTreeMap::new();
    for row in &sample.rows {
        if row.section == "pressure" && row.name.ends_with("/some") {
            if let Some(n) = row.get("avg10_pct") {
                point.insert(row.name.clone(), n);
            }
        }
        if let Some(n) = row.get("unavailable_pct") {
            point.insert("memory unavailable".into(), n);
        }
        if let Some(n) = row.get("busy_pct") {
            point.insert("CPU busy".into(), n);
        }
    }
    while history.len() >= limit.max(1) {
        history.pop_front();
    }
    history.push_back(point);
}
#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn sample(ticks: u64, busy: u64) -> Sample {
        let mut sample = Sample::new();
        let mut row = Row::new("scheduler", "cpu");
        row.put("total_ticks", Value::Counter(ticks));
        row.put("busy_ticks", Value::Counter(busy));
        sample.rows.push(row);
        sample
    }

    #[test]
    fn rates_and_cpu_fraction() {
        let a = sample(100, 30);
        let mut b = sample(300, 80);
        b.at = a.at + Duration::from_secs(2);
        b.compare(&a);
        assert_eq!(b.rows[0].get("busy_pct"), Some(25.0));
        assert_eq!(b.rows[0].rates["busy_ticks"], 25.0);
    }

    #[test]
    fn reset_counters_have_no_rate() {
        let a = sample(900, 400);
        let mut b = sample(30, 10);
        b.at = a.at + Duration::from_secs(1);
        b.compare(&a);
        assert!(b.rows[0].rates.is_empty());
    }

    #[test]
    fn keep_integer_precision() {
        let a = sample(1 << 58, 10);
        let mut b = sample((1 << 58) + 1, 11);
        b.at = a.at + Duration::from_secs(1);
        b.compare(&a);
        assert_eq!(b.rows[0].rates["total_ticks"], 1.0);
    }

    #[test]
    fn trends_are_bounded() {
        let mut history = History::new();
        for i in 0..10 {
            remember(&mut history, &sample(i, 0), 3);
        }
        assert_eq!(history.len(), 3);
    }

    #[test]
    fn new_process_cannot_outrank_measured_cpu_by_memory() {
        let mut new = Row::new("processes", "123/new@10");
        new.put("rss_kib", Value::Count(100000));
        let mut measured = Row::new("processes", "234/active@1");
        measured.rates.insert("cpu_ticks", 0.5);
        assert!(measured.compare_activity(&new).is_gt());
    }
}
