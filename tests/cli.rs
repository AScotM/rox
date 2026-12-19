// SPDX-License-Identifier: GPL-3.0-or-later
use std::{
    fs,
    path::PathBuf,
    process::{Command, Output},
    sync::atomic::{AtomicUsize, Ordering},
};

struct Tree(PathBuf);

impl Tree {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let path = std::env::temp_dir().join(format!(
            "rox-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&path).unwrap();
        Self(path)
    }
    fn put(&self, file: &str, body: &str) {
        let path = self.0.join(file);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, body).unwrap();
    }
    fn run(&self, args: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_rox"))
            .arg("--proc-root")
            .arg(&self.0)
            .arg("--cgroup-root")
            .arg(self.0.join("cg"))
            .args(args)
            .output()
            .unwrap()
    }
    fn ok(&self, args: &[&str]) -> String {
        let result = self.run(args);
        assert!(result.status.success(), "{:?}", result);
        String::from_utf8(result.stdout).unwrap()
    }
}
impl Drop for Tree {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

const PSI:&str="some avg60=2.00 avg10=12.50 avg300=0.01 total=123456\nfull avg10=2.00 avg60=1.00 avg300=0.01 total=900\n";

#[test]
fn pressure_and_thresholds() {
    let t = Tree::new();
    for file in ["cpu", "memory", "io"] {
        t.put(&format!("pressure/{file}"), PSI);
    }
    let text = t.ok(&["--pressure", "--analyze", "--psi-warn", "12.5"]);
    assert!(text.contains("3 findings") && text.contains("12.5%"));
    assert!(!text.contains("SOURCE WARNINGS"));
}

#[test]
fn malformed_psi_is_visible() {
    let t = Tree::new();
    t.put("pressure/cpu", PSI);
    t.put("pressure/io", "some avg10=NaN avg60=0 avg300=0 total=1\n");
    let json = t.ok(&["--pressure", "--format", "json"]);
    assert!(json.contains("malformed PSI") && json.contains("cpu/some"));
}

#[test]
fn nested_cgroup() {
    let t = Tree::new();
    t.put("cg/cgroup.controllers", "cpu memory io");
    t.put(
        "cg/system.slice/test.service/cpu.stat",
        "usage_usec 445\nnr_throttled 7\n",
    );
    t.put("cg/system.slice/test.service/memory.current", "8192\n");
    t.put("cg/system.slice/test.service/pids.current", "14\n");
    for kind in ["cpu", "memory", "io"] {
        t.put(
            &format!("cg/system.slice/test.service/{kind}.pressure"),
            PSI,
        );
    }
    let data = t.ok(&["--cgroup", "system.slice/test.service", "--format", "json"]);
    for key in [
        "\"cpu_us\":445",
        "\"memory_bytes\":8192",
        "\"tasks\":14",
        "test.service/io/full",
        "\"warnings\":[]",
    ] {
        assert!(data.contains(key), "{data}");
    }
}

#[test]
fn no_sources_returns_one() {
    let t = Tree::new();
    assert_eq!(t.run(&["--pressure"]).status.code(), Some(1));
}

#[test]
fn reject_bad_options() {
    let t = Tree::new();
    for args in [
        vec!["--count", "0"],
        vec!["--interval", "NaN"],
        vec!["--cpu-warn", "101"],
        vec!["--cgroup", "../etc"],
        vec!["--watch", "--format", "prometheus"],
        vec!["--bad"],
    ] {
        assert_eq!(t.run(&args).status.code(), Some(2));
    }
}

#[test]
fn cpu_guest_ticks_are_not_double_counted() {
    let t = Tree::new();
    t.put("stat", "cpu  10 5 5 70 10 0 0 0 4 2\ncpu0 1\nctxt 12\n");
    let text = t.ok(&["--scheduler", "--format", "json"]);
    assert!(text.contains("\"busy_ticks\":20") && text.contains("\"total_ticks\":100"));
}

#[test]
fn memory_and_buddy_orders() {
    let t = Tree::new();
    t.put("meminfo", "MemTotal: 1000 kB\nMemAvailable: 100 kB\n");
    t.put("buddyinfo", "Node 0, zone Normal 16 0 0 0 1\n");
    t.put("vmstat", "pgscan_direct 100\n");
    let output = t.ok(&["--memory", "--analyze"]);
    assert!(output.contains("below_order4 50.0%") && output.contains("1 findings"));
}

#[test]
fn disk_columns() {
    let t = Tree::new();
    t.put("diskstats", "8 0 sda 1 2 3 4 5 6 7 8 9 10 11\n");
    let csv = t.ok(&[
        "--disks",
        "--format",
        "csv",
        "--count",
        "2",
        "--interval",
        "0.1",
    ]);
    assert_eq!(csv.matches("timestamp_ms").count(), 1);
    assert!(csv.contains("read_sectors,3,0.000000") && csv.contains("write_sectors,7,"));
}

#[test]
fn irq_descriptors_are_not_counts() {
    let t = Tree::new();
    t.put("interrupts", " CPU0 CPU1\n 42: 10 20 123 driver\n");
    t.put("softirqs", " CPU0 CPU1\n TIMER: 5 6\n");
    let output = t.ok(&["--interrupts", "--format", "prometheus"]);
    assert!(
        output.contains("source=\"irq/42\"} 30") && output.contains("source=\"soft/TIMER\"} 11")
    );
}

#[test]
fn process_name_is_escaped() {
    let t = Tree::new();
    t.put(
        "42/stat",
        "42 (a) \"b) S 0 0 0 0 0 0 0 0 0 0 12 3 0 0 0 0 2 0 399\n",
    );
    t.put("42/status", "VmRSS: 512 kB\n");
    let json = t.ok(&["--processes", "--format", "json"]);
    assert!(
        json.contains("a) \\\"b@399")
            && json.contains("\"cpu_ticks\":15")
            && json.contains("\"rss_kib\":512")
    );
}

#[test]
fn redirected_watch_has_no_control_sequences() {
    let t = Tree::new();
    t.put("pressure/cpu", PSI);
    let text = t.ok(&["--pressure", "--count", "2", "--interval", "0.1"]);
    assert!(!text.contains('\x1b') && text.contains("TRENDS"));
}
