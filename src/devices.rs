// SPDX-License-Identifier: GPL-3.0-or-later
use crate::{
    collect::general,
    filesystem::{Root, SMALL_LIMIT},
    model::{Row, Sample, Value::*},
};
use std::collections::BTreeSet;

const DISKS: &str = "disks";
const IRQS: &str = "interrupts";

fn diskseq(sys: Option<&Root>, major: u32, minor: u32) -> Option<u64> {
    sys?.read(format!("dev/block/{major}:{minor}/diskseq"), SMALL_LIMIT)
        .ok()?
        .trim()
        .parse()
        .ok()
}

fn disk_row(line: &str, sys: Option<&Root>) -> Option<Row> {
    let f: Vec<_> = line.split_whitespace().collect();
    if f.len() < 14 {
        return None;
    }
    let major = f[0].parse::<u32>().ok()?;
    let minor = f[1].parse::<u32>().ok()?;
    let name = f[2];
    let seq = diskseq(sys, major, minor);
    // Disk sequence is a stronger generation marker where sysfs exposes it.
    // The fallback still disambiguates different major/minor pairs and names.
    let identity = match seq {
        Some(seq) => format!("disk:{major}:{minor}:seq:{seq}"),
        None => format!("disk:{major}:{minor}:name:{name}"),
    };
    let mut row = Row::new(DISKS, name).identified(identity);
    let counters = f[3..14]
        .iter()
        .map(|n| n.parse::<u64>())
        .collect::<Result<Vec<_>, _>>()
        .ok()?;
    row.put("major", Count(major as u64));
    row.put("minor", Count(minor as u64));
    if let Some(seq) = seq {
        row.put("diskseq", Count(seq));
    } else {
        row.missing.insert("diskseq");
    }
    for (index, key) in [
        (0, "reads"),
        (1, "reads_merged"),
        (2, "read_sectors"),
        (3, "read_ms"),
        (4, "writes"),
        (5, "writes_merged"),
        (6, "write_sectors"),
        (7, "write_ms"),
        (9, "io_ms"),
        (10, "weighted_io_ms"),
    ] {
        row.put(key, Counter(counters[index]));
    }
    row.put("in_flight", Count(counters[8]));
    for (index, key) in [(2, "read_bytes"), (6, "write_bytes")] {
        if let Some(bytes) = counters[index].checked_mul(512) {
            row.put(key, Counter(bytes));
        }
    }
    // Optional kernel extensions: discard and flush statistics.
    if f.len() >= 18 {
        let discard = f[14..18]
            .iter()
            .map(|n| n.parse::<u64>())
            .collect::<Result<Vec<_>, _>>()
            .ok()?;
        for (field, n) in [
            "discards",
            "discards_merged",
            "discard_sectors",
            "discard_ms",
        ]
        .into_iter()
        .zip(discard)
        {
            row.put(field, Counter(n));
        }
    } else if f.len() != 14 {
        return None;
    }
    if f.len() >= 20 {
        row.put("flushes", Counter(f[18].parse().ok()?));
        row.put("flush_ms", Counter(f[19].parse().ok()?));
    } else if f.len() == 19 {
        return None;
    }
    Some(row)
}

pub fn disks(s: &mut Sample, root: &Root, sys: Option<&Root>) {
    let Some(text) = general(s, DISKS, root, "diskstats") else {
        return;
    };
    let mut valid = 0;
    for line in text.lines().filter(|v| !v.trim().is_empty()) {
        match disk_row(line, sys) {
            Some(row) => {
                valid += 1;
                s.push(row);
            }
            None => s.warn(DISKS, "diskstats: malformed or incomplete device record"),
        }
    }
    if valid == 0 {
        s.warn(DISKS, "diskstats: no valid device records");
    }
}

/// CPU columns must be an explicit, unique list. A numeric driver descriptor
/// after those columns is not part of the counters.
fn irq_header(line: &str) -> Option<Vec<u32>> {
    let cpus = line
        .split_whitespace()
        .map(|word| word.strip_prefix("CPU")?.parse::<u32>().ok())
        .collect::<Option<Vec<_>>>()?;
    let unique: BTreeSet<_> = cpus.iter().collect();
    if cpus.is_empty() || unique.len() != cpus.len() {
        None
    } else {
        Some(cpus)
    }
}

fn irq_row(line: &str, prefix: &str, cpus: &[u32]) -> Option<Row> {
    let (id, rest) = line.split_once(':')?;
    let id = id.trim();
    if id.is_empty() {
        return None;
    }
    let global = prefix == "irq" && matches!(id, "ERR" | "MIS");
    let count = if global { 1 } else { cpus.len() };
    let mut words = rest.split_whitespace();
    let mut total = 0u64;
    for _ in 0..count {
        total = total.checked_add(words.next()?.parse::<u64>().ok()?)?;
    }
    // Keep an IRQ generation hint in the stable identity. Descriptor or
    // CPU-column changes suppress deltas for that interval.
    let descriptor = words.collect::<Vec<_>>().join(" ");
    let topology = if global {
        "global".into()
    } else {
        cpus.iter()
            .map(u32::to_string)
            .collect::<Vec<_>>()
            .join(",")
    };
    let source = format!("{prefix}/{id}");
    let identity = format!("{source}|cpus:{topology}|desc:{descriptor}");
    let mut row = Row::new(IRQS, source).identified(identity);
    row.put("events", Counter(total));
    Some(row)
}

pub fn interrupts(s: &mut Sample, root: &Root) {
    for (source, prefix) in [("interrupts", "irq"), ("softirqs", "soft")] {
        let Some(text) = general(s, IRQS, root, source) else {
            continue;
        };
        let mut lines = text.lines();
        let Some(cpus) = irq_header(lines.next().unwrap_or_default()) else {
            s.warn(
                IRQS,
                format!("{source}: missing or invalid CPU column header"),
            );
            continue;
        };
        let mut valid = 0;
        for line in lines.filter(|v| !v.trim().is_empty()) {
            match irq_row(line, prefix, &cpus) {
                Some(row) => {
                    valid += 1;
                    s.push(row);
                }
                None => s.warn(IRQS, format!("{source}: incomplete or invalid counter row")),
            }
        }
        if valid == 0 {
            s.warn(IRQS, format!("{source}: no valid interrupt records"));
        }
    }
}
