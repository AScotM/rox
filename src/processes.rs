// SPDX-License-Identifier: GPL-3.0-or-later
//! PID reuse and process rename are distinct events. The stat start tick
//! remains a resource identity while the command name is merely a label.

use crate::{
    filesystem::{Root, MAX_DIRECTORY_ENTRIES, SMALL_LIMIT},
    model::{Row, Sample, Value::*},
};

const SECTION: &str = "processes";

#[derive(Debug)]
struct ProcessStat {
    pid: u32,
    command: String,
    ticks: u64,
    start: u64,
    threads: Option<u64>,
}

fn parse_stat(text: &str) -> Option<ProcessStat> {
    // comm can contain whitespace, control characters, and parentheses.
    let (head, tail) = text.rsplit_once(')')?;
    let (pid, comm) = head.split_once('(')?;
    let pid = pid.trim().parse::<u32>().ok()?;
    let fields: Vec<_> = tail.split_whitespace().collect();
    if fields.len() < 20 || fields[0].len() != 1 {
        return None;
    }
    let user = fields[11].parse::<u64>().ok()?;
    let system = fields[12].parse::<u64>().ok()?;
    Some(ProcessStat {
        pid,
        command: comm.chars().take(128).collect(),
        ticks: user.checked_add(system)?,
        start: fields[19].parse().ok()?,
        threads: fields[17].parse().ok(),
    })
}

fn rss(text: &str) -> Result<Option<u64>, ()> {
    let mut result = None;
    for line in text.lines() {
        let Some((key, value)) = line.split_once(':') else {
            continue;
        };
        if key != "VmRSS" {
            continue;
        }
        if result.is_some() {
            return Err(());
        }
        let mut words = value.split_whitespace();
        let n = words.next().ok_or(())?.parse::<u64>().map_err(|_| ())?;
        if words.next() != Some("kB") {
            return Err(());
        }
        result = Some(n);
    }
    Ok(result)
}

pub fn collect(s: &mut Sample, root: &Root, maximum: usize) {
    let entries = match root.entries(".", MAX_DIRECTORY_ENTRIES) {
        Ok(v) => v,
        Err(error) => {
            s.warn(
                SECTION,
                format!("cannot enumerate process directories: {}", error.message),
            );
            return;
        }
    };
    if entries.truncated || entries.failed > 0 {
        s.warn(
            SECTION,
            format!(
                "process directory scan limited or incomplete ({} unreadable entries)",
                entries.failed
            ),
        );
    }
    let mut pids = entries
        .names
        .into_iter()
        .filter_map(|v| v.parse::<u32>().ok())
        .collect::<Vec<_>>();
    pids.sort_unstable();
    pids.dedup();
    if pids.len() > maximum {
        s.warn(
            SECTION,
            format!(
                "process scan limited to {maximum} of {} visible PIDs",
                pids.len()
            ),
        );
        pids.truncate(maximum);
    }
    let mut exited = 0usize;
    let mut denied = 0usize;
    let mut malformed = 0usize;
    for pid in pids {
        let stat_path = format!("{pid}/stat");
        let text = match root.read(&stat_path, SMALL_LIMIT) {
            Ok(v) => v,
            Err(error) if error.missing() => {
                exited += 1;
                continue;
            }
            Err(_) => {
                denied += 1;
                continue;
            }
        };
        let Some(stat) = parse_stat(&text).filter(|v| v.pid == pid) else {
            malformed += 1;
            continue;
        };
        let mut row = Row::new(SECTION, format!("{pid}/{}@{}", stat.command, stat.start))
            .identified(format!("pid:{pid}:start:{}", stat.start));
        row.put("cpu_ticks", Counter(stat.ticks));
        row.put("pid", Count(pid as u64));
        row.put("start_ticks", Count(stat.start));
        if let Some(threads) = stat.threads {
            row.put("threads", Count(threads));
        } else {
            row.missing.insert("threads");
        }
        // status is a separate kernel snapshot. Verify the start tick again
        // before accepting its RSS so a recycled PID cannot donate memory
        // statistics to the previous task. Kernel threads may have no VmRSS.
        match root.read(format!("{pid}/status"), SMALL_LIMIT) {
            Ok(value) => match rss(&value) {
                Ok(Some(memory)) => {
                    let still_same = root
                        .read(&stat_path, SMALL_LIMIT)
                        .ok()
                        .and_then(|v| parse_stat(&v))
                        .is_some_and(|v| v.pid == pid && v.start == stat.start);
                    if still_same {
                        row.put("rss_kib", Count(memory));
                    } else {
                        exited += 1;
                        row.missing.insert("rss_kib");
                    }
                }
                Ok(None) => {
                    row.missing.insert("rss_kib");
                }
                Err(()) => {
                    malformed += 1;
                    row.missing.insert("rss_kib");
                }
            },
            Err(error) => {
                if error.missing() {
                    exited += 1;
                } else {
                    denied += 1;
                }
                row.missing.insert("rss_kib");
            }
        }
        s.push(row);
    }
    if denied != 0 || malformed != 0 {
        s.warn(
            SECTION,
            format!("{denied} inaccessible and {malformed} malformed process record(s)"),
        );
    }
    if exited != 0 {
        // Process churn is normal and distinct from unreadable evidence.
        s.diagnostic(format!(
            "processes: {exited} process read(s) raced with exit or PID replacement"
        ));
    }
}
