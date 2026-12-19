// SPDX-License-Identifier: GPL-3.0-or-later
use std::path::PathBuf;
use std::time::Duration;

pub const SECTIONS: [&str; 7] = [
    "pressure",
    "scheduler",
    "memory",
    "disks",
    "interrupts",
    "processes",
    "cgroups",
];

const HELP: &str = r#"Rox 1.0.0 | Linux resource monitoring
Usage: rox [sections] [options]

Sections (combine freely, default all)
  --pressure     System CPU, memory and I/O pressure
  --scheduler    CPU activity, load, context switches and runnable tasks
  --memory       Memory, swap, page reclaim and free block orders
  --disks        Block device I/O counters and rates
  --interrupts   Hardware and software interrupt counts
  --processes    Process memory and CPU time
  --cgroups      Cgroup v2 resource use and pressure
  --cgroup PATH  Select a relative cgroup path (repeatable, implies --cgroups)

Sampling and output
  --watch             Repeat until stopped
  --interval SEC      Seconds between samples (0.1 to 3600, default 2)
  --count N           Stop after N samples (implies --watch)
  --top N             Maximum rows per table in the terminal (default 5)
  --history N         Samples retained for terminal trends (default 24, max 120)
  --format FORMAT     table, json, csv or prometheus
  --analyze           Print threshold findings for the selected sections
  --psi-warn PCT      Threshold for PSI some avg10 (default 10)
  --memory-warn PCT   Threshold for unavailable memory (default 90)
  --cpu-warn PCT      Threshold for busy CPU time (default 90)
  --proc-root DIR     Override /proc
  --cgroup-root DIR   Override /sys/fs/cgroup
  --version           Show version
  --help              Show this help

In an interactive watch, type a command followed by Enter:
  0 all selected sections, 1 pressure, 2 scheduler, 3 memory, 4 disks,
  5 interrupts, 6 processes, 7 cgroups, a analysis, q quit.
JSON watch emits one object per line. Prometheus takes one snapshot."#;

pub struct Options {
    pub sections: Vec<String>,
    pub groups: Vec<String>,
    pub proc_root: PathBuf,
    pub group_root: PathBuf,
    pub interval: Duration,
    pub count: Option<usize>,
    pub top: usize,
    pub history: usize,
    pub format: String,
    pub analyze: bool,
    pub psi_warn: f64,
    pub memory_warn: f64,
    pub cpu_warn: f64,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            sections: Vec::new(),
            groups: Vec::new(),
            proc_root: "/proc".into(),
            group_root: "/sys/fs/cgroup".into(),
            interval: Duration::from_secs(2),
            count: Some(1),
            top: 5,
            history: 24,
            format: "table".into(),
            analyze: false,
            psi_warn: 10.0,
            memory_warn: 90.0,
            cpu_warn: 90.0,
        }
    }
}

fn positive(value: &str, max: usize) -> Result<usize, String> {
    value
        .parse()
        .ok()
        .filter(|n| (1..=max).contains(n))
        .ok_or_else(|| format!("Expected an integer in 1..={max}, got {value}"))
}

fn number(value: &str, min: f64, max: f64) -> Result<f64, String> {
    value
        .parse()
        .ok()
        .filter(|n| (min..=max).contains(n))
        .ok_or_else(|| format!("Expected a number in {min}..={max}, got {value}"))
}

impl Options {
    pub fn enabled(&self, section: &str) -> bool {
        self.sections.is_empty() || self.sections.iter().any(|s| s == section)
    }

    pub fn parse(mut args: impl Iterator<Item = String>) -> Result<Self, String> {
        let mut opt = Self::default();
        let mut watch = false;
        let mut count = None;
        while let Some(flag) = args.next() {
            let mut value = || {
                args.next()
                    .filter(|v| !v.starts_with("--") && !v.is_empty())
                    .ok_or_else(|| format!("Missing value for {flag}"))
            };
            match flag.as_str() {
                "--help" | "-h" => {
                    println!("{HELP}");
                    std::process::exit(0);
                }
                "--version" | "-V" => {
                    println!("rox {}", env!("CARGO_PKG_VERSION"));
                    std::process::exit(0);
                }
                "--watch" => watch = true,
                "--analyze" => opt.analyze = true,
                "--interval" => {
                    opt.interval = Duration::from_secs_f64(number(&value()?, 0.1, 3600.0)?)
                }
                "--count" => count = Some(positive(&value()?, usize::MAX)?),
                "--top" => opt.top = positive(&value()?, 1000)?,
                "--history" => opt.history = positive(&value()?, 120)?,
                "--psi-warn" => opt.psi_warn = number(&value()?, 0.0, 100.0)?,
                "--memory-warn" => opt.memory_warn = number(&value()?, 0.0, 100.0)?,
                "--cpu-warn" => opt.cpu_warn = number(&value()?, 0.0, 100.0)?,
                "--proc-root" => opt.proc_root = value()?.into(),
                "--cgroup-root" => opt.group_root = value()?.into(),
                "--format" => opt.format = value()?,
                "--cgroup" => {
                    let path = value()?;
                    if path.starts_with('/') || path.split('/').any(|p| p == ".." || p.is_empty()) {
                        return Err("Use a relative cgroup path without ..".into());
                    }
                    opt.sections.push("cgroups".into());
                    if !opt.groups.contains(&path) {
                        opt.groups.push(path);
                    }
                }
                other if other.starts_with("--") && SECTIONS.contains(&&other[2..]) => {
                    opt.sections.push(other[2..].to_string())
                }
                _ => return Err(format!("Unknown option {flag}")),
            }
        }
        opt.count = if watch || count.is_some() {
            count
        } else {
            Some(1)
        };
        match opt.format.as_str() {
            "prometheus" if opt.count != Some(1) => {
                return Err("Prometheus requires one snapshot".into())
            }
            "table" | "json" | "csv" | "prometheus" => (),
            _ => return Err(format!("Unknown format {}", opt.format)),
        }
        Ok(opt)
    }
}
