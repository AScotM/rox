// SPDX-License-Identifier: GPL-3.0-or-later
//! Cgroup v2 resource measurements, keyed by directory generation and path.
// Optional controller files are reported as missing, not invented as zero.

use crate::{
    collect::{optional, pairs, parse_scalar, read},
    filesystem::{Root, MAX_DIRECTORY_ENTRIES, SMALL_LIMIT},
    model::{Row, Sample, Value::*},
    options::Options,
};
use std::{
    collections::BTreeSet,
    path::{Path, PathBuf},
};

const SECTION: &str = "cgroups";

fn scalar(s: &mut Sample, root: &Root, dir: &Path, file: &str, row: &mut Row, field: &'static str) {
    match root.read(dir.join(file), SMALL_LIMIT) {
        Ok(v) => {
            if let Some(n) = parse_scalar(s, SECTION, file, &v) {
                row.put(field, Count(n));
            } else {
                row.missing.insert(field);
            }
        }
        Err(error) => {
            row.missing.insert(field);
            if !error.missing() {
                s.warn(SECTION, format!("{file}: {}", error.message));
            }
        }
    }
}

fn limit(
    s: &mut Sample,
    root: &Root,
    dir: &Path,
    file: &str,
    row: &mut Row,
    field: &'static str,
    unlimited: &'static str,
) {
    match root.read(dir.join(file), SMALL_LIMIT) {
        Ok(v) if v.trim() == "max" => row.put(unlimited, Count(1)),
        Ok(v) => {
            if let Some(n) = parse_scalar(s, SECTION, file, &v) {
                row.put(field, Count(n));
                row.put(unlimited, Count(0));
            }
        }
        Err(error) => {
            row.missing.insert(field);
            if !error.missing() {
                s.warn(SECTION, format!("{file}: {}", error.message));
            }
        }
    }
}

fn cpu_max(s: &mut Sample, root: &Root, dir: &Path, row: &mut Row) {
    let Some(text) = optional(s, SECTION, root, dir.join("cpu.max")) else {
        return;
    };
    let words: Vec<_> = text.split_whitespace().collect();
    if words.len() != 2 {
        s.warn(SECTION, "cpu.max: malformed quota/period");
        return;
    }
    let Ok(period) = words[1].parse::<u64>() else {
        s.warn(SECTION, "cpu.max: malformed period");
        return;
    };
    if period == 0 {
        s.warn(SECTION, "cpu.max: zero period");
        return;
    }
    row.put("cpu_period_us", Count(period));
    if words[0] == "max" {
        row.put("cpu_quota_unlimited", Count(1));
    } else if let Ok(quota) = words[0].parse::<u64>() {
        if quota > 0 {
            row.put("cpu_quota_us", Count(quota));
            row.put("cpu_quota_unlimited", Count(0));
            row.put("quota_cores", Gauge(quota as f64 / period as f64));
        } else {
            s.warn(SECTION, "cpu.max: zero quota");
        }
    } else {
        s.warn(SECTION, "cpu.max: malformed quota");
    }
}

fn io_rows(s: &mut Sample, root: &Root, dir: &Path, label: &str, identity: &str) -> Vec<Row> {
    let Some(text) = optional(s, SECTION, root, dir.join("io.stat")) else {
        return Vec::new();
    };
    let mut rows = Vec::new();
    for line in text.lines().filter(|l| !l.trim().is_empty()) {
        let mut words = line.split_whitespace();
        let Some(device) = words.next() else { continue };
        let Some((major, minor)) = device.split_once(':') else {
            s.warn(SECTION, "io.stat: missing major:minor");
            continue;
        };
        let (Ok(major), Ok(minor)) = (major.parse::<u32>(), minor.parse::<u32>()) else {
            s.warn(SECTION, "io.stat: invalid major:minor");
            continue;
        };
        let device = format!("{major}:{minor}");
        let mut row = Row::new(
            SECTION,
            format!("{}/io/{device}", label.trim_end_matches('/')),
        )
        .identified(format!("{identity}:io:{device}"));
        let mut seen = BTreeSet::new();
        let mut valid = true;
        for word in words {
            let Some((key, value)) = word.split_once('=') else {
                valid = false;
                break;
            };
            let field = match key {
                "rbytes" => "read_bytes",
                "wbytes" => "write_bytes",
                "rios" => "reads",
                "wios" => "writes",
                "dbytes" => "discard_bytes",
                "dios" => "discards",
                _ => continue,
            };
            let Ok(n) = value.parse::<u64>() else {
                valid = false;
                break;
            };
            if !seen.insert(field) {
                valid = false;
                break;
            }
            row.put(field, Counter(n));
        }
        if valid && !row.values.is_empty() {
            rows.push(row);
        } else {
            s.warn(
                SECTION,
                "io.stat: malformed, duplicate or unrecognized counter row",
            );
        }
    }
    rows
}

fn group(s: &mut Sample, root: &Root, dir: &Path, label: &str, id: crate::filesystem::ObjectId) {
    let identity = format!("cgroup:{}:{label}", id.label());
    let mut row = Row::new(SECTION, label).identified(identity.clone());
    scalar(s, root, dir, "memory.current", &mut row, "memory_bytes");
    scalar(s, root, dir, "pids.current", &mut row, "tasks");
    scalar(s, root, dir, "memory.swap.current", &mut row, "swap_bytes");
    limit(
        s,
        root,
        dir,
        "memory.max",
        &mut row,
        "memory_limit_bytes",
        "memory_unlimited",
    );
    limit(
        s,
        root,
        dir,
        "pids.max",
        &mut row,
        "pids_limit",
        "pids_unlimited",
    );
    if let (Some(used), Some(max)) = (row.get("memory_bytes"), row.get("memory_limit_bytes")) {
        if max > 0.0 {
            row.put("memory_limit_pct", Gauge(100.0 * used / max));
        }
    }

    if let Some(text) = read(s, SECTION, root, dir.join("cpu.stat"), SMALL_LIMIT) {
        pairs(
            s,
            SECTION,
            "cpu.stat",
            &text,
            &[
                ("usage_usec", "cpu_us"),
                ("user_usec", "cpu_user_us"),
                ("system_usec", "cpu_system_us"),
                ("nr_periods", "cpu_periods"),
                ("nr_throttled", "throttles"),
                ("throttled_usec", "throttled_us"),
                ("nr_bursts", "cpu_bursts"),
                ("burst_usec", "burst_us"),
            ],
            &mut row,
            true,
        );
        if row.get("cpu_us").is_none() {
            s.warn(SECTION, "cpu.stat: missing usage_usec");
        }
    }
    cpu_max(s, root, dir, &mut row);
    if let Some(text) = optional(s, SECTION, root, dir.join("memory.events")) {
        pairs(
            s,
            SECTION,
            "memory.events",
            &text,
            &[
                ("low", "memory_low_events"),
                ("high", "memory_high_events"),
                ("max", "memory_max_events"),
                ("oom", "memory_oom_events"),
                ("oom_kill", "memory_oom_kills"),
                ("oom_group_kill", "memory_oom_group_kills"),
            ],
            &mut row,
            true,
        );
    }
    if let Some(text) = optional(s, SECTION, root, dir.join("memory.stat")) {
        pairs(
            s,
            SECTION,
            "memory.stat",
            &text,
            &[
                ("anon", "memory_anon_bytes"),
                ("file", "memory_file_bytes"),
                ("kernel", "memory_kernel_bytes"),
                ("slab", "memory_slab_bytes"),
            ],
            &mut row,
            false,
        );
        pairs(
            s,
            SECTION,
            "memory.stat",
            &text,
            &[
                ("pgfault", "memory_faults"),
                ("pgmajfault", "memory_major_faults"),
            ],
            &mut row,
            true,
        );
    }
    let mut rows = vec![row];
    rows.extend(io_rows(s, root, dir, label, &identity));
    for name in ["cpu", "memory", "io"] {
        let resource = format!("{}/{name}", label.trim_end_matches('/'));
        let pressure_id = format!("{identity}:pressure:{name}");
        rows.extend(crate::pressure::rows(
            s,
            root,
            &dir.join(format!("{name}.pressure")),
            SECTION,
            &resource,
            &pressure_id,
        ));
    }

    // A removed/recreated group can expose a mixture of counters. Only
    // commit rows if the directory generation still matches.
    if root.directory_id(dir).ok() != Some(id) {
        s.warn(SECTION, "cgroup changed while collecting; rows omitted");
        return;
    }
    for mut row in rows {
        row.group = Some(label.to_owned());
        s.push(row);
    }
}

fn child_paths(s: &mut Sample, root: &Root, limit: usize) -> Vec<PathBuf> {
    let mut paths = vec![PathBuf::from(".")];
    let entries = match root.entries(".", MAX_DIRECTORY_ENTRIES) {
        Ok(v) => v,
        Err(error) => {
            s.warn(
                SECTION,
                format!("cannot enumerate cgroups: {}", error.message),
            );
            return paths;
        }
    };
    if entries.truncated || entries.failed > 0 {
        s.warn(SECTION, "cgroup directory enumeration incomplete");
    }
    for name in entries.names {
        if root.directory_id(&name).is_err() {
            continue;
        }
        if paths.len() > limit {
            s.warn(
                SECTION,
                format!("cgroup scan limited to {limit} direct children"),
            );
            break;
        }
        paths.push(PathBuf::from(name));
    }
    paths
}

pub fn collect(s: &mut Sample, root: &Root, opt: &Options) {
    if read(s, SECTION, root, "cgroup.controllers", SMALL_LIMIT).is_none() {
        s.warn(SECTION, "cgroup v2 controllers file unavailable");
        return;
    }
    let paths = if opt.groups.is_empty() {
        child_paths(s, root, opt.max_cgroups)
    } else {
        opt.groups.iter().map(PathBuf::from).collect()
    };
    let mut seen = BTreeSet::new();
    for path in paths {
        let relative = match root.canonical_relative(&path) {
            Ok(dir) => dir,
            Err(error) => {
                s.warn(
                    SECTION,
                    format!("invalid or missing group {:?}: {}", path, error.message),
                );
                continue;
            }
        };
        let id = match root.directory_id(&relative) {
            Ok(id) => id,
            Err(error) => {
                s.warn(SECTION, format!("group unavailable: {}", error.message));
                continue;
            }
        };
        if !seen.insert((id.device, id.inode)) {
            continue;
        }
        let label = if relative.as_os_str().is_empty() {
            "/".into()
        } else {
            format!("/{}", relative.display())
        };
        group(s, root, &relative, &label, id);
    }
}
