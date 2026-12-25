// SPDX-License-Identifier: GPL-3.0-or-later
use crate::{
    collect::{general, pairs},
    filesystem::Root,
    model::{Row, Sample, Value::*},
};
use std::collections::BTreeSet;

const SECTION: &str = "scheduler";
const COMPONENTS: [&str; 8] = [
    "user_ticks",
    "nice_ticks",
    "system_ticks",
    "idle_ticks",
    "iowait_ticks",
    "irq_ticks",
    "softirq_ticks",
    "steal_ticks",
];

fn load(s: &mut Sample, text: &str) {
    let fields: Vec<_> = text.split_whitespace().collect();
    if fields.len() < 3 {
        s.warn(SECTION, "loadavg: fewer than three load averages");
        return;
    }
    let parsed = fields[..3]
        .iter()
        .map(|v| v.parse::<f64>())
        .collect::<Result<Vec<_>, _>>();
    let Ok(values) = parsed else {
        s.warn(SECTION, "loadavg: malformed load averages");
        return;
    };
    if values.iter().any(|v| !v.is_finite() || *v < 0.0) {
        s.warn(SECTION, "loadavg: invalid load averages");
        return;
    }
    let mut row = Row::new(SECTION, "load");
    for (name, value) in ["load1", "load5", "load15"].into_iter().zip(values) {
        row.put(name, Gauge(value));
    }
    if let Some((runnable, total)) = fields.get(3).and_then(|v| v.split_once('/')) {
        match (runnable.parse::<u64>(), total.parse::<u64>()) {
            (Ok(r), Ok(t)) if r <= t => {
                row.put("runnable", Count(r));
                row.put("tasks", Count(t));
            }
            _ => s.warn(SECTION, "loadavg: malformed runnable/task counts"),
        }
    }
    s.push(row);
}

pub fn stat(s: &mut Sample, text: &str) {
    let mut ids = BTreeSet::new();
    let mut aggregate = None;
    let mut bad = false;
    for line in text.lines() {
        let mut f = line.split_whitespace();
        let Some(label) = f.next() else { continue };
        if label == "cpu" {
            if aggregate.is_some() {
                bad = true;
                continue;
            }
            aggregate = Some(
                f.take(8)
                    .map(str::parse::<u64>)
                    .collect::<Result<Vec<_>, _>>(),
            );
        } else if let Some(id) = label.strip_prefix("cpu").filter(|v| !v.is_empty()) {
            if let Ok(id) = id.parse::<u32>() {
                if !ids.insert(id) {
                    bad = true;
                }
            }
        }
    }
    if bad {
        s.warn(SECTION, "stat: duplicate CPU records");
    }
    let mut row = Row::new(SECTION, "cpu");
    if !ids.is_empty() {
        row.put("logical_cpus", Count(ids.len() as u64));
        row.identity = format!(
            "cpu:{}",
            ids.iter().map(u32::to_string).collect::<Vec<_>>().join(",")
        );
    } else {
        row.identity = "cpu:topology-unverified".into();
        s.warn(SECTION, "stat: no visible per-CPU identifiers");
    }
    // A malformed aggregate never counts as a zero-valued CPU sample.
    if !bad {
        if let Some(Ok(ticks)) = aggregate {
            if ticks.len() >= 4 {
                if let Some(total) = ticks.iter().try_fold(0u64, |sum, &n| sum.checked_add(n)) {
                    // Linux already includes guest ticks in user and nice.
                    let idle = ticks[3];
                    let wait = ticks.get(4).copied().unwrap_or(0);
                    row.put("total_ticks", Counter(total));
                    row.put("busy_ticks", Counter(total - idle - wait));
                    for (field, n) in COMPONENTS.into_iter().zip(ticks) {
                        row.put(field, Counter(n));
                    }
                } else {
                    s.warn(SECTION, "stat: CPU counter sum overflow");
                }
            } else {
                s.warn(SECTION, "stat: incomplete CPU aggregate");
            }
        } else {
            s.warn(SECTION, "stat: missing or malformed CPU aggregate");
        }
    }
    s.push(row);

    let mut tasks = Row::new(SECTION, "tasks");
    pairs(
        s,
        SECTION,
        "stat",
        text,
        &[("procs_running", "runnable"), ("procs_blocked", "blocked")],
        &mut tasks,
        false,
    );
    pairs(
        s,
        SECTION,
        "stat",
        text,
        &[
            ("ctxt", "context_switches"),
            ("processes", "forks"),
            ("intr", "interrupts"),
        ],
        &mut tasks,
        true,
    );
    s.push(tasks);
}

pub fn collect(s: &mut Sample, root: &Root) {
    if let Some(text) = general(s, SECTION, root, "loadavg") {
        load(s, &text);
    }
    if let Some(text) = general(s, SECTION, root, "stat") {
        stat(s, &text);
    }
}
