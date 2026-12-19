// SPDX-License-Identifier: GPL-3.0-or-later
use crate::model::{Row, Sample, Value::*};
use crate::options::Options;
use std::fs;
use std::path::Path;

pub fn read(sample: &mut Sample, path: &Path) -> Option<String> {
    match fs::read_to_string(path) {
        Ok(text) => Some(text),
        Err(e) => {
            sample.warnings.push(format!("{}: {e}", path.display()));
            None
        }
    }
}

pub fn pairs(text: &str, fields: &[(&'static str, &'static str)], row: &mut Row, counter: bool) {
    for line in text.lines() {
        let mut words = line.split_whitespace();
        let Some(key) = words.next() else { continue };
        if let Some((_, name)) = fields.iter().find(|(k, _)| *k == key.trim_end_matches(':')) {
            if let Some(n) = words.next().and_then(|v| v.parse().ok()) {
                row.put(name, if counter { Counter(n) } else { Count(n) });
            }
        }
    }
}

fn scheduler(s: &mut Sample, root: &Path) {
    if let Some(text) = read(s, &root.join("loadavg")) {
        let mut row = Row::new("scheduler", "load");
        for (name, v) in ["load1", "load5", "load15"]
            .into_iter()
            .zip(text.split_whitespace())
        {
            if let Ok(n) = v.parse::<f64>() {
                if n.is_finite() {
                    row.put(name, Gauge(n));
                }
            }
        }
        s.rows.push(row);
    }
    let Some(text) = read(s, &root.join("stat")) else {
        return;
    };
    let mut cpu = Row::new("scheduler", "cpu");
    // guest and guest_nice are already included in user and nice.
    if let Some(line) = text.lines().find(|l| l.starts_with("cpu ")) {
        let ticks: Result<Vec<u64>, _> = line
            .split_whitespace()
            .skip(1)
            .take(8)
            .map(str::parse)
            .collect();
        if let Ok(t) = ticks {
            if t.len() >= 4 {
                if let Some(total) = t.iter().try_fold(0u64, |sum, &v| sum.checked_add(v)) {
                    cpu.put("total_ticks", Counter(total));
                    cpu.put("busy_ticks", Counter(total - t[3] - t.get(4).unwrap_or(&0)));
                }
            }
        }
    }
    cpu.put(
        "logical_cpus",
        Count(
            text.lines()
                .filter(|l| {
                    l.starts_with("cpu") && l.as_bytes().get(3).is_some_and(u8::is_ascii_digit)
                })
                .count() as u64,
        ),
    );
    s.rows.push(cpu);
    let mut tasks = Row::new("scheduler", "tasks");
    pairs(
        &text,
        &[("procs_running", "runnable"), ("procs_blocked", "blocked")],
        &mut tasks,
        false,
    );
    pairs(
        &text,
        &[("ctxt", "context_switches"), ("processes", "forks")],
        &mut tasks,
        true,
    );
    s.rows.push(tasks);
}

fn memory(s: &mut Sample, root: &Path) {
    if let Some(text) = read(s, &root.join("meminfo")) {
        let mut row = Row::new("memory", "ram");
        pairs(
            &text,
            &[
                ("MemTotal", "total_kib"),
                ("MemAvailable", "available_kib"),
                ("SwapTotal", "swap_total_kib"),
                ("SwapFree", "swap_free_kib"),
            ],
            &mut row,
            false,
        );
        if let (Some(total), Some(avail)) = (row.get("total_kib"), row.get("available_kib")) {
            if total > 0.0 && avail <= total {
                row.put("unavailable_pct", Gauge(100.0 * (1.0 - avail / total)));
            }
        }
        s.rows.push(row);
    }
    if let Some(text) = read(s, &root.join("vmstat")) {
        let mut row = Row::new("memory", "reclaim");
        pairs(
            &text,
            &[
                ("pgscan_direct", "scan_direct"),
                ("pgscan_kswapd", "scan_kswapd"),
                ("pgsteal_direct", "steal_direct"),
                ("pgsteal_kswapd", "steal_kswapd"),
                ("pgmajfault", "major_faults"),
                ("pswpin", "swap_in"),
                ("pswpout", "swap_out"),
            ],
            &mut row,
            true,
        );
        s.rows.push(row);
    }
    if let Some(text) = read(s, &root.join("buddyinfo")) {
        for line in text.lines() {
            let f: Vec<_> = line.split_whitespace().collect();
            if f.len() < 5 {
                continue;
            }
            let Ok(blocks) = f[4..]
                .iter()
                .map(|v| v.parse::<u64>())
                .collect::<Result<Vec<_>, _>>()
            else {
                continue;
            };
            let mut row = Row::new(
                "memory",
                format!("node{}/{}", f[1].trim_end_matches(','), f[3]),
            );
            let mut pages = 0.0;
            let mut small = 0.0;
            for (order, &count) in blocks.iter().take(64).enumerate() {
                let size = count as f64 * (1u64 << order) as f64;
                pages += size;
                if order < 4 {
                    small += size;
                }
            }
            if let Some(i) = blocks.iter().rposition(|&n| n > 0) {
                row.put("max_order", Count(i as u64));
            }
            if pages > 0.0 {
                row.put("below_order4_pct", Gauge(100.0 * small / pages));
            }
            row.put("free_pages", Gauge(pages));
            s.rows.push(row);
        }
    }
}

fn disks(s: &mut Sample, root: &Path) {
    let Some(text) = read(s, &root.join("diskstats")) else {
        return;
    };
    for line in text.lines() {
        let f: Vec<_> = line.split_whitespace().collect();
        if f.len() < 14 {
            continue;
        }
        let mut row = Row::new("disks", f[2]);
        for (i, key) in [
            (3, "reads"),
            (5, "read_sectors"),
            (7, "writes"),
            (9, "write_sectors"),
            (12, "io_ms"),
        ] {
            if let Ok(n) = f[i].parse() {
                row.put(key, Counter(n));
            }
        }
        if let Ok(n) = f[11].parse() {
            row.put("in_flight", Count(n));
        }
        s.rows.push(row);
    }
}

fn interrupts(s: &mut Sample, root: &Path) {
    for (file, prefix) in [("interrupts", "irq"), ("softirqs", "soft")] {
        let Some(text) = read(s, &root.join(file)) else {
            continue;
        };
        let mut lines = text.lines();
        let cpus = lines
            .next()
            .unwrap_or("")
            .split_whitespace()
            .filter(|v| v.starts_with("CPU"))
            .count();
        if cpus == 0 {
            s.warnings.push(format!("{file}: no CPU columns"));
            continue;
        }
        for line in lines {
            let Some((id, rest)) = line.split_once(':') else {
                continue;
            };
            let mut values = rest.split_whitespace();
            let counts: Vec<u64> = values
                .by_ref()
                .take(cpus)
                .map_while(|v| v.parse().ok())
                .collect();
            if counts.is_empty() {
                continue;
            }
            let mut row = Row::new("interrupts", format!("{prefix}/{}", id.trim()));
            row.put(
                "events",
                Counter(counts.iter().copied().fold(0, u64::saturating_add)),
            );
            s.rows.push(row);
        }
    }
}

fn processes(s: &mut Sample, root: &Path) {
    let Ok(dirs) = fs::read_dir(root) else {
        s.warnings.push("Cannot enumerate processes".into());
        return;
    };
    let mut skipped = 0;
    for dir in dirs.flatten() {
        let Ok(pid) = dir.file_name().to_string_lossy().parse::<u32>() else {
            continue;
        };
        let Ok(data) = fs::read(dir.path().join("stat")) else {
            skipped += 1;
            continue;
        };
        let text = String::from_utf8_lossy(&data);
        // comm can contain whitespace and closing parentheses.
        let Some((head, tail)) = text.rsplit_once(')') else {
            continue;
        };
        let Some((_, comm)) = head.split_once('(') else {
            continue;
        };
        let v: Vec<_> = tail.split_whitespace().collect();
        if v.len() < 20 {
            continue;
        }
        let (Ok(user), Ok(system), Ok(start)) = (
            v[11].parse::<u64>(),
            v[12].parse::<u64>(),
            v[19].parse::<u64>(),
        ) else {
            continue;
        };
        // Include start time so a recycled PID cannot inherit an old CPU rate.
        let mut row = Row::new("processes", format!("{pid}/{comm}@{start}"));
        row.put("cpu_ticks", Counter(user.saturating_add(system)));
        if let Ok(n) = v[17].parse() {
            row.put("threads", Count(n));
        }
        if let Ok(status) = fs::read_to_string(dir.path().join("status")) {
            pairs(&status, &[("VmRSS", "rss_kib")], &mut row, false);
        }
        s.rows.push(row);
    }
    if skipped > 0 {
        s.warnings.push(format!(
            "Skipped {skipped} inaccessible or exited processes"
        ));
    }
}

pub fn capture(opt: &Options) -> Sample {
    let mut sample = Sample::new();
    let s = &mut sample;
    let root = &opt.proc_root;
    if opt.enabled("pressure") {
        crate::pressure::system(s, root);
    }
    if opt.enabled("scheduler") {
        scheduler(s, root);
    }
    if opt.enabled("memory") {
        memory(s, root);
    }
    if opt.enabled("disks") {
        disks(s, root);
    }
    if opt.enabled("interrupts") {
        interrupts(s, root);
    }
    if opt.enabled("processes") {
        processes(s, root);
    }
    if opt.enabled("cgroups") {
        crate::pressure::groups(s, opt);
    }
    s.rows.retain(|row| !row.values.is_empty());
    sample
}
