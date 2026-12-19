// SPDX-License-Identifier: GPL-3.0-or-later
use crate::collect::{pairs, read};
use crate::model::{Row, Sample, Value::*};
use crate::options::Options;
use std::{fs, path::Path};

fn parse_line(section: &'static str, resource: &str, line: &str) -> Option<Row> {
    let mut words = line.split_whitespace();
    let kind = words.next()?;
    if !matches!(kind, "some" | "full") {
        return None;
    }
    let mut row = Row::new(section, format!("{resource}/{kind}"));
    for field in words {
        let (key, value) = field.split_once('=')?;
        match key {
            "total" => row.put("stall_us", Counter(value.parse().ok()?)),
            "avg10" | "avg60" | "avg300" => {
                let n = value.parse::<f64>().ok()?;
                if !(0.0..=100.0).contains(&n) {
                    return None;
                }
                let name = match key {
                    "avg10" => "avg10_pct",
                    "avg60" => "avg60_pct",
                    _ => "avg300_pct",
                };
                row.put(name, Gauge(n));
            }
            _ => (),
        }
    }
    (row.values.len() == 4).then_some(row)
}

fn pressure(s: &mut Sample, path: &Path, section: &'static str, resource: &str) {
    if let Some(text) = read(s, path) {
        let mut some = false;
        for line in text.lines() {
            if let Some(row) = parse_line(section, resource, line) {
                some |= row.name.ends_with("/some");
                s.rows.push(row);
            } else {
                s.warnings
                    .push(format!("{}: malformed PSI row", path.display()));
            }
        }
        if !some {
            s.warnings
                .push(format!("{}: missing some row", path.display()));
        }
    }
}

pub fn system(s: &mut Sample, root: &Path) {
    for name in ["cpu", "memory", "io"] {
        pressure(s, &root.join("pressure").join(name), "pressure", name);
    }
}

pub fn groups(s: &mut Sample, opt: &Options) {
    let Ok(root) = opt.group_root.canonicalize() else {
        s.warnings
            .push(format!("{} unavailable", opt.group_root.display()));
        return;
    };
    if !root.join("cgroup.controllers").is_file() {
        s.warnings.push("No cgroup v2 controllers file".into());
        return;
    }
    let mut paths = opt.groups.clone();
    if paths.is_empty() {
        paths.push(".".into());
        if let Ok(entries) = fs::read_dir(&root) {
            let mut names: Vec<_> = entries
                .flatten()
                .filter(|e| e.file_type().is_ok_and(|f| f.is_dir()))
                .filter_map(|e| e.file_name().into_string().ok())
                .collect();
            names.sort();
            if names.len() > 64 {
                s.warnings.push("Cgroup scan limited to 64 children".into());
            }
            paths.extend(names.into_iter().take(64));
        }
    }
    let mut seen = std::collections::BTreeSet::new();
    for path in paths {
        let Ok(dir) = root.join(&path).canonicalize() else {
            s.warnings.push(format!("Missing cgroup {path}"));
            continue;
        };
        if !dir.starts_with(&root) || !dir.is_dir() {
            s.warnings.push(format!("Invalid cgroup {path}"));
            continue;
        }
        if !seen.insert(dir.clone()) {
            continue;
        }
        let label = if dir == root {
            "/".to_string()
        } else {
            format!("/{}", dir.strip_prefix(&root).unwrap().display())
        };
        let mut row = Row::new("cgroups", &label);
        for (file, key) in [
            ("memory.current", "memory_bytes"),
            ("pids.current", "tasks"),
        ] {
            if let Ok(v) = fs::read_to_string(dir.join(file)) {
                if let Ok(n) = v.trim().parse() {
                    row.put(key, Count(n));
                }
            }
        }
        if let Some(text) = read(s, &dir.join("cpu.stat")) {
            pairs(
                &text,
                &[("usage_usec", "cpu_us"), ("nr_throttled", "throttles")],
                &mut row,
                true,
            );
        }
        s.rows.push(row);
        for name in ["cpu", "memory", "io"] {
            let resource = format!("{}/{name}", label.trim_end_matches('/'));
            pressure(
                s,
                &dir.join(format!("{name}.pressure")),
                "cgroups",
                &resource,
            );
        }
    }
}
