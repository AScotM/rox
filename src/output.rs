// SPDX-License-Identifier: GPL-3.0-or-later
use crate::model::{History, Row, Sample, Value};
use crate::options::{Options, SECTIONS};
use std::{
    collections::{BTreeMap, BTreeSet},
    fmt::Write,
};

fn quoted(text: &str) -> String {
    let mut out = String::from("\"");
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            c if c.is_control() => write!(out, "\\u{:04x}", c as u32).unwrap(),
            _ => out.push(c),
        }
    }
    out.push('"');
    out
}

fn safe(text: &str) -> String {
    text.chars()
        .map(|c| {
            if c.is_control() || matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}') {
                '?'
            } else {
                c
            }
        })
        .collect()
}

fn strings(values: &[String]) -> String {
    values
        .iter()
        .map(|s| quoted(s))
        .collect::<Vec<_>>()
        .join(",")
}

fn json(s: &Sample) -> String {
    let elapsed = s
        .elapsed
        .map(|n| format!("{n:.9}"))
        .unwrap_or_else(|| "null".into());
    let mut out = format!(
        r#"{{"schema":2,"timestamp_ms":{},"state":{},"scope":{{"proc":{},"cgroups":{},"sysfs":{}}},"collection_ms":{},"elapsed_seconds":{},"rate_state":{},"rate_gaps":{},"counter_resets":{},"warning_count":{},"warnings_omitted":{},"warnings":[{}],"alerts":[{}],"collection":{{"#,
        s.time,
        quoted(s.state()),
        quoted(s.proc_scope),
        quoted(s.cgroup_scope),
        quoted(s.sys_scope),
        s.collection_ms,
        elapsed,
        quoted(s.rate_state),
        s.rate_gaps,
        s.non_monotonic,
        s.warning_count,
        s.warning_count - s.warnings.len(),
        strings(&s.warnings),
        strings(&s.alerts)
    );
    for (index, (section, coverage)) in s.coverage.iter().enumerate() {
        if index != 0 {
            out.push(',');
        }
        write!(
            out,
            r#"{}:{{"state":{},"rows":{},"metrics":{},"warnings":{},"optional_missing":{}}}"#,
            quoted(section),
            quoted(coverage.state()),
            coverage.rows,
            coverage.metrics,
            coverage.warnings,
            coverage.optional_missing
        )
        .unwrap();
    }
    out.push_str(r#"},"rows":["#);
    for (i, row) in s.rows.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        write!(
            out,
            r#"{{"section":{},"name":{},"identity":{},"group":{},"missing":[{}],"values":{{"#,
            quoted(row.section),
            quoted(&row.name),
            quoted(&row.identity),
            row.group
                .as_ref()
                .map(|g| quoted(g))
                .unwrap_or_else(|| "null".into()),
            row.missing
                .iter()
                .map(|v| quoted(v))
                .collect::<Vec<_>>()
                .join(",")
        )
        .unwrap();
        for (j, (field, value)) in row.values.iter().enumerate() {
            if j > 0 {
                out.push(',');
            }
            write!(out, "{}:{}", quoted(field), value.raw()).unwrap();
        }
        out.push_str(r#"},"per_second":{"#);
        for (j, (field, n)) in row.rates.iter().enumerate() {
            if j > 0 {
                out.push(',');
            }
            write!(out, "{}:{n:.6}", quoted(field)).unwrap();
        }
        out.push_str("}}");
    }
    out.push_str("]}\n");
    out
}

fn csv_field(text: &str) -> String {
    format!("\"{}\"", text.replace('"', "\"\""))
}

fn csv(s: &Sample, first: bool) -> String {
    let mut out = String::new();
    if first {
        out.push_str(
            "timestamp_ms,section,name,metric,value,per_second,identity,group,sample_state\n",
        );
    }
    for row in &s.rows {
        for (key, value) in &row.values {
            let rate = row
                .rates
                .get(key)
                .map(|v| format!("{v:.6}"))
                .unwrap_or_default();
            writeln!(
                out,
                "{},{},{},{},{},{},{},{},{}",
                s.time,
                row.section,
                csv_field(&row.name),
                key,
                value.raw(),
                rate,
                csv_field(&row.identity),
                csv_field(row.group.as_deref().unwrap_or("")),
                s.state()
            )
            .unwrap();
        }
    }
    out
}

fn prom_label(value: &str) -> String {
    value
        .replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace('\n', "\\n")
}

type MetricFamily<'a> = (bool, Vec<(&'a Row, &'a Value)>);

fn prometheus(s: &Sample) -> String {
    let mut out = format!(
        "rox_collection_warnings {}\nrox_threshold_alerts {}\nrox_collection_complete {}\nrox_collection_duration_seconds {:.6}\n",
        s.warning_count, s.alerts.len(), usize::from(s.state() == "complete"), s.collection_ms as f64 / 1000.0
    );
    for (section, coverage) in &s.coverage {
        writeln!(
            out,
            "rox_collection_section_rows{{section=\"{section}\",state=\"{}\"}} {}",
            coverage.state(),
            coverage.rows
        )
        .unwrap();
        writeln!(
            out,
            "rox_collection_section_warnings{{section=\"{section}\"}} {}",
            coverage.warnings
        )
        .unwrap();
        writeln!(
            out,
            "rox_collection_optional_missing{{section=\"{section}\"}} {}",
            coverage.optional_missing
        )
        .unwrap();
    }
    // Group every metric family together. TYPE is emitted exactly once,
    // before data, with stable identity labels for disambiguation.
    let mut families: BTreeMap<String, MetricFamily<'_>> = BTreeMap::new();
    for row in &s.rows {
        for (field, value) in &row.values {
            let counter = matches!(value, Value::Counter(_));
            let suffix = if counter { "_total" } else { "" };
            let metric = format!("rox_{}_{field}{suffix}", row.section);
            families
                .entry(metric)
                .or_insert_with(|| (counter, Vec::new()))
                .1
                .push((row, value));
        }
    }
    for (metric, (counter, samples)) in families {
        writeln!(
            out,
            "# TYPE {metric} {}",
            if counter { "counter" } else { "gauge" }
        )
        .unwrap();
        for (row, value) in samples {
            let name = prom_label(&row.name);
            let identity = prom_label(&row.identity);
            writeln!(
                out,
                r#"{metric}{{source="{name}",identity="{identity}"}} {}"#,
                value.raw()
            )
            .unwrap();
        }
    }
    out
}

fn cell(row: &Row, key: &str, v: Value, after_first: bool) -> String {
    if let Some(rate) = row.rates.get(key) {
        return format!("{rate:.1}/s");
    }
    match v {
        Value::Counter(_) if after_first => format!("{} [raw]", v.raw()),
        Value::Gauge(n) if key.ends_with("_pct") => format!("{n:.1}%"),
        Value::Gauge(n) => format!("{n:.2}"),
        _ => v.raw(),
    }
}

fn display_name(row: &Row) -> String {
    let name = if row.section == "processes" {
        row.name.rsplit_once('@').map(|p| p.0).unwrap_or(&row.name)
    } else {
        &row.name
    };
    let text = safe(name);
    if text.chars().count() > 25 {
        format!("{}…", text.chars().take(24).collect::<String>())
    } else {
        text
    }
}

fn display_row(out: &mut String, row: &Row, width: usize, after_first: bool) {
    let mut line = format!("  {:25}", display_name(row));
    let mut first = true;
    for (&key, &value) in &row.values {
        let name = key.strip_suffix("_pct").unwrap_or(key);
        let part = format!("  {name} {}", cell(row, key, value, after_first));
        if !first && line.chars().count() + part.len() > width {
            writeln!(out, "{line}").unwrap();
            line = " ".repeat(27);
        }
        first = false;
        line.push_str(&part);
    }
    writeln!(out, "{line}").unwrap();
}

// The overview stays short enough for a conventional 80-column terminal.
// Numbered views retain the complete field names and detailed readings.
fn overview(s: &Sample, after_first: bool) -> String {
    let mut out = String::new();
    let value = |section: &str, name: &str, key: &str| {
        s.rows
            .iter()
            .find(|r| r.section == section && r.name == name)
            .and_then(|r| r.values.get(key).map(|&v| cell(r, key, v, after_first)))
            .unwrap_or_else(|| "--".into())
    };
    writeln!(
        out,
        "\n  CPU busy {:10} load 1m {:9} context switches {}",
        value("scheduler", "cpu", "busy_pct"),
        value("scheduler", "load", "load1"),
        value("scheduler", "tasks", "context_switches")
    )
    .unwrap();
    writeln!(
        out,
        "  RAM unavailable {:10} available {} KiB   major faults {}",
        value("memory", "ram", "unavailable_pct"),
        value("memory", "ram", "available_kib"),
        value("memory", "reclaim", "major_faults")
    )
    .unwrap();
    out.push_str("\n  PRESSURE / SOME       10 sec      60 sec     300 sec\n");
    for name in ["cpu/some", "memory/some", "io/some"] {
        writeln!(
            out,
            "  {name:17} {:>10}  {:>10}  {:>10}",
            value("pressure", name, "avg10_pct"),
            value("pressure", name, "avg60_pct"),
            value("pressure", name, "avg300_pct")
        )
        .unwrap();
    }
    out.push('\n');
    for (heading, section) in [
        ("Disk", "disks"),
        ("IRQ", "interrupts"),
        ("Process", "processes"),
    ] {
        if let Some(row) = s
            .rows
            .iter()
            .filter(|r| r.section == section)
            .max_by(|a, b| a.compare_activity(b))
        {
            let unit = match section {
                "processes" if row.activity_rate().is_none() => "KiB RSS",
                "processes" => "CPU ticks/s",
                "disks" if row.activity_rate().is_none() => "sectors",
                "disks" => "sectors/s",
                _ if row.activity_rate().is_none() => "events",
                _ => "events/s",
            };
            writeln!(
                out,
                "  {heading:10} {:25} {:12.1} {unit}",
                display_name(row),
                row.score()
            )
            .unwrap();
        }
    }
    writeln!(
        out,
        "  Cgroup rows {}   Alerts {}   Source warnings {}",
        s.rows
            .iter()
            .filter_map(|r| r.group.as_deref())
            .collect::<BTreeSet<_>>()
            .len(),
        s.alerts.len(),
        s.warning_count
    )
    .unwrap();
    out
}

// Keep each selected cgroup together instead of slicing a flat stream of
// unrelated rows. Rank by measured CPU rate, or by RSS-like memory evidence
// on the first snapshot; include at most ten I/O rows per selected group.
fn select_groups(rows: Vec<&Row>, top: usize) -> Vec<&Row> {
    let mut by_group: BTreeMap<&str, Vec<&Row>> = BTreeMap::new();
    for row in rows {
        by_group
            .entry(row.group.as_deref().unwrap_or(&row.name))
            .or_default()
            .push(row);
    }
    let mut groups = by_group.into_iter().collect::<Vec<_>>();
    groups.sort_by(|(a, x), (b, y)| {
        let xx = x.iter().find(|r| r.name.as_str() == *a);
        let yy = y.iter().find(|r| r.name.as_str() == *b);
        match (xx, yy) {
            (Some(x), Some(y)) => y.compare_activity(x).then_with(|| a.cmp(b)),
            (Some(_), None) => std::cmp::Ordering::Less,
            (None, Some(_)) => std::cmp::Ordering::Greater,
            _ => a.cmp(b),
        }
    });
    let mut selected = Vec::new();
    for (name, mut group) in groups.into_iter().take(top) {
        let rank = |r: &Row| {
            if r.name == name {
                0
            } else if r.values.contains_key("avg10_pct") {
                1
            } else {
                2
            }
        };
        group.sort_by(|a, b| rank(a).cmp(&rank(b)).then_with(|| a.name.cmp(&b.name)));
        selected.extend(group.into_iter().take(7 + top.min(10)));
    }
    selected
}

pub struct Display {
    pub focus: Option<&'static str>,
    pub analyze: bool,
    pub interactive: bool,
    pub width: usize,
}

impl Display {
    fn table(&self, s: &Sample, opt: &Options, history: &History, index: usize) -> String {
        let mut out = String::new();
        if self.interactive {
            out.push_str("\x1b[2J\x1b[H");
        }
        writeln!(
            out,
            "ROX  /  LINUX RESOURCE MONITOR     sample {}     Unix ms {}",
            index, s.time
        )
        .unwrap();
        writeln!(
            out,
            "Collection: {}  duration: {} ms  rates: {}  gaps: {}  resets: {}",
            s.state(),
            s.collection_ms,
            s.rate_state,
            s.rate_gaps,
            s.non_monotonic
        )
        .unwrap();
        if let Some(seconds) = s.elapsed {
            writeln!(out, "Measured interval: {seconds:.3}s").unwrap();
        }
        if self.interactive {
            out.push_str("0 all  1 PSI  2 CPU  3 RAM  4 disks  5 IRQ  6 PID  7 groups  a alerts  q quit\nCommand + Enter\n");
        }
        let compact = self.interactive && self.focus.is_none() && opt.sections.is_empty();
        if compact {
            out.push_str(&overview(s, index > 1));
        } else {
            for section in SECTIONS {
                if !opt.enabled(section) || self.focus.is_some_and(|f| f != section) {
                    continue;
                }
                let mut rows: Vec<_> = s.rows.iter().filter(|r| r.section == section).collect();
                if matches!(section, "processes" | "interrupts" | "disks") {
                    rows.sort_by(|a, b| b.compare_activity(a).then_with(|| a.name.cmp(&b.name)));
                }
                let limit = if matches!(section, "pressure" | "memory" | "scheduler") {
                    rows.len()
                } else if section == "cgroups" {
                    opt.top * (7 + opt.top.min(10))
                } else {
                    opt.top
                };
                let total = rows.len();
                if section == "cgroups" {
                    rows = select_groups(rows, opt.top);
                }
                let shown = limit.min(rows.len());
                let title = section.to_ascii_uppercase();
                if self.interactive {
                    out.push_str("\x1b[1;36m");
                }
                write!(out, "\n{title}").unwrap();
                if self.interactive {
                    out.push_str("\x1b[0m");
                }
                writeln!(out, "   {shown}/{total}").unwrap();
                for row in rows.into_iter().take(shown) {
                    display_row(&mut out, row, self.width, index > 1);
                }
            }
        }
        if history.len() > 1 {
            let symbols = ['.', '1', '2', '3', '4', '5', '6', '7', '8', '9', '#'];
            if let Some(latest) = history.back().filter(|v| !v.is_empty()) {
                out.push_str("\nTRENDS   oldest to newest, 0 to 100%, - missing\n");
                for key in latest.keys() {
                    let chart: String = history
                        .iter()
                        .map(|point| {
                            point
                                .get(key)
                                .map(|&v| symbols[((v / 10.0).round() as usize).min(10)])
                                .unwrap_or('-')
                        })
                        .collect();
                    writeln!(out, "  {key:20} {chart}").unwrap();
                }
            }
        }
        if self.analyze {
            writeln!(out, "\nTHRESHOLDS   {} findings", s.alerts.len()).unwrap();
            for alert in &s.alerts {
                writeln!(out, "  ! {}", safe(alert)).unwrap();
            }
            if index == 1 && opt.enabled("scheduler") {
                out.push_str("  CPU busy percentage needs a second sample.\n");
            }
        }
        if !compact || self.analyze {
            out.push_str("\nCOLLECTION COVERAGE\n");
            for (section, coverage) in &s.coverage {
                writeln!(
                    out,
                    "  {section:12} {:11} rows {:5} warnings {:4} optional omissions {}",
                    coverage.state(),
                    coverage.rows,
                    coverage.warnings,
                    coverage.optional_missing
                )
                .unwrap();
            }
        }
        if s.warning_count != 0 && (!compact || self.analyze) {
            writeln!(out, "\nSOURCE WARNINGS   {}", s.warning_count).unwrap();
            for warning in s.warnings.iter().take(8) {
                writeln!(out, "  {}", safe(warning)).unwrap();
            }
            if s.warning_count > 8 {
                writeln!(out, "  ... {} additional warnings", s.warning_count - 8).unwrap();
            }
        }
        out
    }

    pub fn render(&self, s: &Sample, opt: &Options, history: &History, index: usize) -> String {
        match opt.format.as_str() {
            "json" => json(s),
            "csv" => csv(s, index == 1),
            "prometheus" => prometheus(s),
            _ => self.table(s, opt, history, index),
        }
    }
}
