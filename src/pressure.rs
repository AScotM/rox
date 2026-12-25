// SPDX-License-Identifier: GPL-3.0-or-later
use crate::{
    collect::read,
    filesystem::{Root, SMALL_LIMIT},
    model::{Row, Sample, Value::*},
};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
};

fn parse_line(
    section: &'static str,
    resource: &str,
    identity: &str,
    line: &str,
) -> Option<(String, Row)> {
    let mut words = line.split_whitespace();
    let kind = words.next()?;
    if !matches!(kind, "some" | "full") {
        return None;
    }
    let mut row =
        Row::new(section, format!("{resource}/{kind}")).identified(format!("{identity}/{kind}"));
    let mut seen = BTreeSet::new();
    for field in words {
        let (key, value) = field.split_once('=')?;
        match key {
            "total" => {
                if !seen.insert(key) {
                    return None;
                }
                row.put("stall_us", Counter(value.parse().ok()?));
            }
            "avg10" | "avg60" | "avg300" => {
                if !seen.insert(key) {
                    return None;
                }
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
    (row.values.len() == 4).then_some((kind.to_string(), row))
}

pub fn rows(
    s: &mut Sample,
    root: &Root,
    path: &Path,
    section: &'static str,
    resource: &str,
    identity: &str,
) -> Vec<Row> {
    let Some(text) = read(s, section, root, path, SMALL_LIMIT) else {
        return Vec::new();
    };
    let mut found = BTreeMap::new();
    let mut seen = BTreeSet::new();
    for line in text.lines().filter(|v| !v.trim().is_empty()) {
        match parse_line(section, resource, identity, line) {
            Some((kind, row)) => {
                if !seen.insert(kind.clone()) {
                    found.remove(&kind);
                    s.warn(
                        section,
                        format!("{}: duplicate PSI {kind} row", path.display()),
                    );
                } else {
                    found.insert(kind, row);
                }
            }
            None => s.warn(section, format!("{}: malformed PSI row", path.display())),
        }
    }
    if !found.contains_key("some") {
        s.warn(
            section,
            format!("{}: missing valid some row", path.display()),
        );
    }
    found.into_values().collect()
}

pub fn system(s: &mut Sample, root: &Root) {
    for name in ["cpu", "memory", "io"] {
        let path = Path::new("pressure").join(name);
        for row in rows(s, root, &path, "pressure", name, name) {
            s.push(row);
        }
    }
}
