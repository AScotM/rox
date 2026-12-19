// SPDX-License-Identifier: GPL-3.0-or-later
use crate::options::Options;
use std::collections::{BTreeMap, VecDeque};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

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

pub struct Row {
    pub section: &'static str,
    pub name: String,
    pub values: BTreeMap<&'static str, Value>,
    pub rates: BTreeMap<&'static str, f64>,
}

impl Row {
    pub fn new(section: &'static str, name: impl Into<String>) -> Self {
        Self {
            section,
            name: name.into(),
            values: BTreeMap::new(),
            rates: BTreeMap::new(),
        }
    }
    pub fn put(&mut self, field: &'static str, value: Value) {
        self.values.insert(field, value);
    }
    pub fn get(&self, field: &str) -> Option<f64> {
        self.values.get(field).map(|v| v.number())
    }
    pub fn activity_rate(&self) -> Option<f64> {
        match self.section {
            "processes" => self.rates.get("cpu_ticks").copied(),
            "interrupts" => self.rates.get("events").copied(),
            "disks" => Some(self.rates.get("read_sectors")? + self.rates.get("write_sectors")?),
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
            _ => 0.0,
        })
    }

    // A row without a baseline belongs after every row with a rate.
    pub fn compare_activity(&self, other: &Self) -> std::cmp::Ordering {
        self.activity_rate()
            .is_some()
            .cmp(&other.activity_rate().is_some())
            .then_with(|| self.score().total_cmp(&other.score()))
    }
}

pub struct Sample {
    pub time: u64,
    pub at: Instant,
    pub rows: Vec<Row>,
    pub warnings: Vec<String>,
    pub alerts: Vec<String>,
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
            alerts: Vec::new(),
        }
    }

    // Subtract integers before conversion. A reset or a new identity has no rate.
    pub fn compare(&mut self, previous: &Self) {
        let seconds = self.at.duration_since(previous.at).as_secs_f64();
        if seconds == 0.0 {
            return;
        }
        let old: BTreeMap<_, _> = previous
            .rows
            .iter()
            .map(|r| ((r.section, r.name.as_str()), r))
            .collect();
        for row in &mut self.rows {
            let Some(before) = old.get(&(row.section, row.name.as_str())) else {
                continue;
            };
            for (&key, value) in &row.values {
                if let (Value::Counter(n), Some(Value::Counter(p))) =
                    (value, before.values.get(key))
                {
                    if let Some(delta) = n.checked_sub(*p) {
                        row.rates.insert(key, delta as f64 / seconds);
                    }
                }
            }
            if let (Some(&busy), Some(&total)) =
                (row.rates.get("busy_ticks"), row.rates.get("total_ticks"))
            {
                if total > 0.0 && busy <= total {
                    row.put("busy_pct", Value::Gauge(100.0 * busy / total));
                }
            }
        }
    }

    pub fn analyze(&mut self, opt: &Options) {
        for row in &self.rows {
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
            point.insert("memory used".into(), n);
        }
        if let Some(n) = row.get("busy_pct") {
            point.insert("CPU busy".into(), n);
        }
    }
    if history.len() == limit {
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
