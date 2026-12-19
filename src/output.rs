// SPDX-License-Identifier: GPL-3.0-or-later
use crate::model::{History, Row, Sample, Value};
use crate::options::{Options, SECTIONS};
use std::fmt::Write;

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
        .map(|c| if c.is_control() { '?' } else { c })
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
    let mut out = format!(
        "{{\"timestamp_ms\":{},\"warnings\":[{}],\"alerts\":[{}],\"rows\":[",
        s.time,
        strings(&s.warnings),
        strings(&s.alerts)
    );
    for (i, row) in s.rows.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        write!(
            out,
            "{{\"section\":{},\"name\":{},\"values\":{{",
            quoted(row.section),
            quoted(&row.name)
        )
        .unwrap();
        for (j, (field, value)) in row.values.iter().enumerate() {
            if j > 0 {
                out.push(',');
            }
            write!(out, "\"{field}\":{}", value.raw()).unwrap();
        }
        out.push_str("},\"per_second\":{");
        for (j, (field, n)) in row.rates.iter().enumerate() {
            if j > 0 {
                out.push(',');
            }
            write!(out, "\"{field}\":{n:.6}").unwrap();
        }
        out.push_str("}}");
    }
    out.push_str("]}\n");
    out
}

fn csv(s: &Sample, first: bool) -> String {
    let mut out = String::new();
    if first {
        out.push_str("timestamp_ms,section,name,metric,value,per_second\n");
    }
    for row in &s.rows {
        let label = row.name.replace('"', "\"\"");
        for (key, value) in &row.values {
            let rate = row
                .rates
                .get(key)
                .map(|v| format!("{v:.6}"))
                .unwrap_or_default();
            writeln!(
                out,
                "{},{},\"{}\",{},{},{}",
                s.time,
                row.section,
                label,
                key,
                value.raw(),
                rate
            )
            .unwrap();
        }
    }
    out
}

fn prometheus(s: &Sample) -> String {
    let mut out = format!(
        "rox_collection_warnings {}\nrox_threshold_alerts {}\n",
        s.warnings.len(),
        s.alerts.len()
    );
    for row in &s.rows {
        let label = row
            .name
            .replace('\\', "\\\\")
            .replace('"', "\\\"")
            .replace('\n', "\\n");
        for (field, value) in &row.values {
            let suffix = if matches!(value, Value::Counter(_)) {
                "_total"
            } else {
                ""
            };
            writeln!(
                out,
                "rox_{}_{field}{suffix}{{source=\"{label}\"}} {}",
                row.section,
                value.raw()
            )
            .unwrap();
        }
    }
    out
}

fn cell(row: &Row, key: &str, v: Value) -> String {
    if let Some(rate) = row.rates.get(key) {
        return format!("{rate:.1}/s");
    }
    match v {
        Value::Gauge(n) if key.ends_with("_pct") => format!("{n:.1}%"),
        Value::Gauge(n) if key == "free_pages" => format!("{n:.0}"),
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

fn display_row(out: &mut String, row: &Row, width: usize) {
    let mut line = format!("  {:25}", display_name(row));
    let mut first = true;
    for (&key, &value) in &row.values {
        let name = key.strip_suffix("_pct").unwrap_or(key);
        let part = format!("  {name} {}", cell(row, key, value));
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
fn overview(s: &Sample) -> String {
    let mut out = String::new();
    let value = |section: &str, name: &str, key: &str| {
        s.rows
            .iter()
            .find(|r| r.section == section && r.name == name)
            .and_then(|r| r.values.get(key).map(|&v| cell(r, key, v)))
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
        "  RAM used {:10} available {} KiB   major faults {}",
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
        s.rows.iter().filter(|r| r.section == "cgroups").count(),
        s.alerts.len(),
        s.warnings.len()
    )
    .unwrap();
    out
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
        if self.interactive {
            out.push_str("0 all  1 PSI  2 CPU  3 RAM  4 disks  5 IRQ  6 PID  7 groups  a alerts  q quit\nCommand + Enter\n");
        }
        let compact = self.interactive && self.focus.is_none() && opt.sections.is_empty();
        if compact {
            out.push_str(&overview(s));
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
                    opt.top * 7
                } else {
                    opt.top
                };
                let shown = limit.min(rows.len());
                let title = section.to_ascii_uppercase();
                if self.interactive {
                    out.push_str("\x1b[1;36m");
                }
                write!(out, "\n{title}").unwrap();
                if self.interactive {
                    out.push_str("\x1b[0m");
                }
                writeln!(out, "   {shown}/{}", rows.len()).unwrap();
                for row in rows.into_iter().take(shown) {
                    display_row(&mut out, row, self.width);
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
        if !s.warnings.is_empty() && (!compact || self.analyze) {
            writeln!(out, "\nSOURCE WARNINGS   {}", s.warnings.len()).unwrap();
            for warning in s.warnings.iter().take(8) {
                writeln!(out, "  {}", safe(warning)).unwrap();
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
