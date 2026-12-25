// SPDX-License-Identifier: GPL-3.0-or-later
use crate::{
    collect::{general, pairs},
    filesystem::Root,
    model::{Row, Sample, Value::*},
};
const SECTION: &str = "memory";

fn meminfo(s: &mut Sample, text: &str) {
    let mut row = Row::new(SECTION, "ram");
    let fields = [
        ("MemTotal", "total_kib"),
        ("MemAvailable", "available_kib"),
        ("MemFree", "free_kib"),
        ("Buffers", "buffers_kib"),
        ("Cached", "cached_kib"),
        ("AnonPages", "anon_kib"),
        ("Slab", "slab_kib"),
        ("SReclaimable", "slab_reclaimable_kib"),
        ("Dirty", "dirty_kib"),
        ("Writeback", "writeback_kib"),
        ("SwapTotal", "swap_total_kib"),
        ("SwapFree", "swap_free_kib"),
    ];
    let mut valid = String::new();
    for line in text.lines() {
        let Some((key, value)) = line.split_once(':') else {
            continue;
        };
        if !fields.iter().any(|(name, _)| *name == key.trim()) {
            continue;
        }
        let words = value.split_whitespace().collect::<Vec<_>>();
        if words.len() != 2 || words[1] != "kB" {
            s.warn(
                SECTION,
                format!("meminfo: {key} has invalid unit or field count"),
            );
            // Retain a malformed key marker so duplicate fields are rejected
            // rather than allowing a valid second occurrence to overwrite it.
            valid.push_str(key);
            valid.push_str(": invalid\n");
        } else {
            valid.push_str(line);
            valid.push('\n');
        }
    }
    pairs(s, SECTION, "meminfo", &valid, &fields, &mut row, false);
    match (row.get("total_kib"), row.get("available_kib")) {
        (Some(total), Some(avail)) if total > 0.0 && avail <= total => {
            row.put("unavailable_pct", Gauge(100.0 * (1.0 - avail / total)));
        }
        _ => s.warn(
            SECTION,
            "meminfo: missing or inconsistent MemTotal/MemAvailable",
        ),
    }
    if let (Some(total), Some(free)) = (row.get("swap_total_kib"), row.get("swap_free_kib")) {
        if total > 0.0 && free <= total {
            row.put("swap_used_pct", Gauge(100.0 * (1.0 - free / total)));
        } else if free > total {
            s.warn(SECTION, "meminfo: inconsistent swap counters");
        }
    }
    s.push(row);
}

fn reclaim(s: &mut Sample, text: &str) {
    let mut row = Row::new(SECTION, "reclaim");
    pairs(
        s,
        SECTION,
        "vmstat",
        text,
        &[
            ("pgscan_direct", "scan_direct"),
            ("pgscan_kswapd", "scan_kswapd"),
            ("pgsteal_direct", "steal_direct"),
            ("pgsteal_kswapd", "steal_kswapd"),
            ("pgscan_khugepaged", "scan_khugepaged"),
            ("pgsteal_khugepaged", "steal_khugepaged"),
            ("pgfault", "faults"),
            ("pgmajfault", "major_faults"),
            ("pswpin", "swap_in"),
            ("pswpout", "swap_out"),
            ("oom_kill", "oom_kills"),
            ("allocstall_normal", "allocstall_normal"),
            ("compact_stall", "compact_stall"),
            ("compact_fail", "compact_fail"),
            ("compact_success", "compact_success"),
        ],
        &mut row,
        true,
    );
    if row.values.is_empty() {
        s.warn(SECTION, "vmstat: no recognized counters");
    }
    s.push(row);
}

fn buddy_line(line: &str) -> Option<Row> {
    let fields: Vec<_> = line.split_whitespace().collect();
    if fields.len() < 5 || fields[0] != "Node" || fields[2] != "zone" {
        return None;
    }
    let node = fields[1].strip_suffix(',')?.parse::<u32>().ok()?;
    let zone = fields[3];
    let blocks = fields[4..]
        .iter()
        .map(|v| v.parse::<u64>())
        .collect::<Result<Vec<_>, _>>()
        .ok()?;
    if blocks.len() > 64 {
        return None;
    }
    let mut pages = 0u128;
    let mut small = 0u128;
    for (order, &count) in blocks.iter().enumerate() {
        let size = (count as u128).checked_shl(order as u32)?;
        pages = pages.checked_add(size)?;
        if order < 4 {
            small = small.checked_add(size)?;
        }
    }
    let pages = u64::try_from(pages).ok()?;
    let mut row = Row::new(SECTION, format!("node{node}/{zone}"));
    if let Some(order) = blocks.iter().rposition(|&n| n > 0) {
        row.put("max_order", Count(order as u64));
    }
    if pages > 0 {
        row.put(
            "below_order4_pct",
            Gauge(100.0 * small as f64 / pages as f64),
        );
    }
    row.put("free_pages", Count(pages));
    Some(row)
}

pub fn collect(s: &mut Sample, root: &Root) {
    if let Some(text) = general(s, SECTION, root, "meminfo") {
        meminfo(s, &text);
    }
    if let Some(text) = general(s, SECTION, root, "vmstat") {
        reclaim(s, &text);
    }
    if let Some(text) = general(s, SECTION, root, "buddyinfo") {
        let mut count = 0;
        for line in text.lines().filter(|l| !l.trim().is_empty()) {
            match buddy_line(line) {
                Some(row) => {
                    count += 1;
                    s.push(row);
                }
                None => s.warn(SECTION, "buddyinfo: malformed or overflowing zone record"),
            }
        }
        if count == 0 {
            s.warn(SECTION, "buddyinfo: no valid zone records");
        }
    }
}
