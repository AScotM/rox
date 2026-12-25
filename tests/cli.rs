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
        output
            .lines()
            .any(|l| l.contains("source=\"irq/42\"") && l.ends_with("} 30"))
            && output
                .lines()
                .any(|l| l.contains("source=\"soft/TIMER\"") && l.ends_with("} 11"))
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

// Regression fixtures introduced in version 2.0.0.
use std::io::{BufRead, BufReader};
use std::os::unix::fs::symlink;
use std::process::Stdio;
use std::thread;
use std::time::{Duration, Instant};

const QUIET_PSI: &str = "some avg10=1.00 avg60=2.00 avg300=0.01 total=123456\nfull avg10=0.00 avg60=0.00 avg300=0.00 total=900\n";

fn pressure_fixture(t: &Tree, prefix: &str) {
    for name in ["cpu", "memory", "io"] {
        t.put(&format!("{prefix}/{name}"), QUIET_PSI);
    }
}

fn cgroup_fixture(t: &Tree, name: &str, usage: u64) {
    t.put("cg/cgroup.controllers", "cpu memory io pids");
    t.put(
        &format!("cg/{name}/cpu.stat"),
        &format!("usage_usec {usage}\nnr_throttled 2\n"),
    );
    t.put(&format!("cg/{name}/memory.current"), "8192\n");
    t.put(&format!("cg/{name}/pids.current"), "5\n");
    for resource in ["cpu", "memory", "io"] {
        t.put(&format!("cg/{name}/{resource}.pressure"), QUIET_PSI);
    }
}

fn pair(t: &Tree, args: &[&str], update: impl FnOnce()) -> (String, String, i32) {
    let mut child = Command::new(env!("CARGO_BIN_EXE_rox"))
        .arg("--proc-root")
        .arg(&t.0)
        .arg("--cgroup-root")
        .arg(t.0.join("cg"))
        .args(["--format", "json", "--count", "2", "--interval", "0.3"])
        .args(args)
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let mut reader = BufReader::new(child.stdout.take().unwrap());
    let mut first = String::new();
    let mut second = String::new();
    assert!(reader.read_line(&mut first).unwrap() > 0);
    update();
    assert!(reader.read_line(&mut second).unwrap() > 0);
    let status = child.wait().unwrap().code().unwrap_or(-1);
    (first, second, status)
}

#[test]
fn malformed_scheduler_is_unavailable_not_zero() {
    let t = Tree::new();
    t.put("stat", "invalid\n");
    t.put("loadavg", "not-a-number\n");
    let r = t.run(&["--scheduler", "--format", "json"]);
    assert_eq!(r.status.code(), Some(1));
    let out = String::from_utf8_lossy(&r.stdout);
    assert!(out.contains("\"state\":\"unavailable\""));
    assert!(out.contains("\"rows\":[]"));
    assert!(!out.contains("\"logical_cpus\":0"));
}

#[test]
fn negative_load_and_wrong_memory_units_are_rejected() {
    let t = Tree::new();
    t.put("loadavg", "-1 0 0\n");
    t.put("stat", "cpu 10 5 5 80 0 0 0 0\ncpu0 1\n");
    let r = t.run(&["--scheduler", "--strict", "--format", "json"]);
    assert_eq!(r.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&r.stdout).contains("invalid load averages"));
    t.put("meminfo", "MemTotal: 10 MB\nMemAvailable: 1 kB\n");
    t.put("vmstat", "pgscan_direct 100\n");
    t.put("buddyinfo", "Node 0, zone Normal 1 2 3\n");
    let r = t.run(&["--memory", "--strict", "--format", "json"]);
    assert_eq!(r.status.code(), Some(1));
    let out = String::from_utf8_lossy(&r.stdout);
    assert!(out.contains("invalid unit") && !out.contains("\"unavailable_pct\":"));
}

#[test]
fn truncated_irq_cpu_columns_are_not_partial_sums() {
    let t = Tree::new();
    t.put("interrupts", " CPU0 CPU1\n 42: 10 driver\n ERR: 7\n");
    t.put("softirqs", " CPU0 CPU1\n TIMER: 5 6\n");
    let r = t.run(&["--interrupts", "--strict", "--format", "json"]);
    assert_eq!(r.status.code(), Some(1));
    let out = String::from_utf8_lossy(&r.stdout);
    assert!(!out.contains("\"name\":\"irq/42\""));
    assert!(out.contains("\"name\":\"irq/ERR\"") && out.contains("\"events\":7"));
    assert!(out.contains("incomplete or invalid counter row"));
}

#[test]
fn duplicate_psi_rows_are_not_exported() {
    let t = Tree::new();
    pressure_fixture(&t, "pressure");
    t.put("pressure/cpu", &format!("{QUIET_PSI}{QUIET_PSI}"));
    let r = t.run(&["--pressure", "--format", "prometheus", "--strict"]);
    assert_eq!(r.status.code(), Some(1));
    let out = String::from_utf8_lossy(&r.stdout);
    assert!(!out.contains("source=\"cpu/some\""));
    assert!(out.contains("source=\"io/some\""));
    assert_eq!(
        out.matches("# TYPE rox_pressure_avg10_pct gauge").count(),
        1
    );
    assert!(String::from_utf8_lossy(&r.stderr).contains("duplicate PSI"));
}

#[test]
fn duplicate_psi_fields_are_invalid() {
    let t = Tree::new();
    pressure_fixture(&t, "pressure");
    t.put(
        "pressure/cpu",
        "some avg10=1 avg10=2 avg60=0 avg300=0 total=1\n",
    );
    let out = t.ok(&["--pressure", "--format", "json"]);
    assert!(!out.contains("\"name\":\"cpu/some\"") && out.contains("malformed PSI"));
}

#[test]
fn duplicate_disk_rows_are_removed() {
    let t = Tree::new();
    t.put(
        "diskstats",
        "8 0 sda 1 2 3 4 5 6 7 8 9 10 11\n8 0 sda 1 2 3 4 5 6 7 8 9 10 11\n",
    );
    let r = t.run(&["--disks", "--format", "json"]);
    assert_eq!(r.status.code(), Some(1));
    let out = String::from_utf8_lossy(&r.stdout);
    assert!(out.contains("duplicate identity") && out.contains("\"rows\":[]"));
}

#[test]
fn disk_major_minor_replacement_has_no_rate() {
    let t = Tree::new();
    t.put("diskstats", "8 0 sda 1 2 3 4 5 6 7 8 9 10 11\n");
    let (_, second, code) = pair(&t, &["--disks"], || {
        t.put("diskstats", "9 1 sda 11 2 33 4 55 6 77 8 9 100 11\n");
    });
    assert_eq!(code, 0);
    assert!(second.contains("disk:9:1:name:sda") && second.contains("\"per_second\":{}"));
}

#[test]
fn diskseq_generation_change_has_no_rate() {
    let t = Tree::new();
    t.put("diskstats", "8 0 sda 1 2 3 4 5 6 7 8 9 10 11\n");
    t.put("sys/dev/block/8:0/diskseq", "123\n");
    let sys = t.0.join("sys");
    let (a, b, code) = pair(
        &t,
        &["--disks", "--sys-root", sys.to_str().unwrap()],
        || {
            t.put("sys/dev/block/8:0/diskseq", "124\n");
            t.put("diskstats", "8 0 sda 11 2 33 4 55 6 77 8 9 100 11\n");
        },
    );
    assert_eq!(code, 0);
    assert!(a.contains("seq:123") && b.contains("seq:124") && b.contains("\"per_second\":{}"));
}

#[test]
fn renamed_process_keeps_counter_identity() {
    let t = Tree::new();
    t.put(
        "42/stat",
        "42 (before) S 0 0 0 0 0 0 0 0 0 0 12 3 0 0 0 0 2 0 399\n",
    );
    t.put("42/status", "VmRSS: 512 kB\n");
    let (_, b, code) = pair(&t, &["--processes"], || {
        t.put(
            "42/stat",
            "42 (after) S 0 0 0 0 0 0 0 0 0 0 22 3 0 0 0 0 2 0 399\n",
        );
    });
    assert_eq!(code, 0);
    assert!(b.contains("42/after@399") && b.contains("pid:42:start:399"));
    assert!(b.contains("\"per_second\":{\"cpu_ticks\":"));
}

#[test]
fn reused_pid_has_no_rate() {
    let t = Tree::new();
    t.put(
        "42/stat",
        "42 (process) S 0 0 0 0 0 0 0 0 0 0 12 3 0 0 0 0 2 0 399\n",
    );
    let (_, b, code) = pair(&t, &["--processes"], || {
        t.put(
            "42/stat",
            "42 (process) S 0 0 0 0 0 0 0 0 0 0 22 3 0 0 0 0 2 0 400\n",
        );
    });
    assert_eq!(code, 0);
    assert!(b.contains("pid:42:start:400") && b.contains("\"per_second\":{}"));
}

#[test]
fn malformed_pid_header_is_not_a_valid_process() {
    let t = Tree::new();
    t.put(
        "42/stat",
        "43 (wrong) S 0 0 0 0 0 0 0 0 0 0 12 3 0 0 0 0 2 0 399\n",
    );
    assert_eq!(t.run(&["--processes"]).status.code(), Some(1));
}

#[test]
fn changed_boot_identity_suppresses_monotonic_rates() {
    let t = Tree::new();
    t.put("sys/kernel/random/boot_id", "boot-a\n");
    t.put("diskstats", "8 0 sda 1 2 3 4 5 6 7 8 9 10 11\n");
    let (_, b, code) = pair(&t, &["--disks"], || {
        t.put("sys/kernel/random/boot_id", "boot-b\n");
        t.put("diskstats", "8 0 sda 2 2 4 4 6 6 8 8 9 11 11\n");
    });
    assert_eq!(code, 0);
    assert!(b.contains("boot_identity_changed") && b.contains("\"per_second\":{}"));
}

#[test]
fn changed_cpu_topology_suppresses_cpu_ratio() {
    let t = Tree::new();
    t.put("stat", "cpu 10 5 5 70 10 0 0 0\ncpu0 1\n");
    t.put("loadavg", "0 0 0\n");
    let (_, b, code) = pair(&t, &["--scheduler"], || {
        t.put("stat", "cpu 30 5 10 120 20 0 0 0\ncpu0 1\ncpu1 1\n");
    });
    assert_eq!(code, 0);
    assert!(b.contains("cpu:0,1") && !b.contains("\"busy_pct\":"));
}

#[test]
fn decreasing_cpu_component_suppresses_aggregate_rate() {
    let t = Tree::new();
    t.put("stat", "cpu 10 5 5 70 10 0 0 0\ncpu0 1\n");
    t.put("loadavg", "0 0 0\n");
    let (_, b, code) = pair(&t, &["--scheduler"], || {
        t.put("stat", "cpu 30 5 10 120 5 0 0 0\ncpu0 1\n");
    });
    assert_eq!(code, 0);
    assert!(b.contains("\"counter_resets\":1") && !b.contains("\"busy_pct\":"));
}

#[test]
fn cgroup_recreation_suppresses_old_counters() {
    let t = Tree::new();
    cgroup_fixture(&t, "test", 100);
    let (_, b, code) = pair(&t, &["--cgroup", "test"], || {
        fs::rename(t.0.join("cg/test"), t.0.join("cg/retired")).unwrap();
        cgroup_fixture(&t, "test", 200);
    });
    assert_eq!(code, 0);
    assert!(b.contains("\"cpu_us\":200") && !b.contains("\"per_second\":{\"cpu_us\":"));
}

#[test]
fn cgroup_optional_fields_and_escaped_paths_are_visible() {
    let t = Tree::new();
    cgroup_fixture(&t, "test", 100);
    t.put("cg/test/memory.current", "bad\n");
    fs::remove_file(t.0.join("cg/test/pids.current")).unwrap();
    let r = t.run(&["--cgroup", "test", "--strict", "--format", "json"]);
    assert_eq!(r.status.code(), Some(1));
    let out = String::from_utf8_lossy(&r.stdout);
    assert!(out.contains("malformed integer") && out.contains("\"missing\":[\"memory_bytes\""));
    let outside = Tree::new();
    outside.put("outside", "424242\n");
    fs::remove_file(t.0.join("cg/test/memory.current")).unwrap();
    symlink(
        outside.0.join("outside"),
        t.0.join("cg/test/memory.current"),
    )
    .unwrap();
    let out = t.ok(&["--cgroup", "test", "--format", "json"]);
    assert!(out.contains("path escapes collection root") && !out.contains("424242"));
}

#[test]
fn cgroup_extended_metrics_and_oom_alert() {
    let t = Tree::new();
    cgroup_fixture(&t, "test", 100);
    t.put("cg/test/cpu.max", "200000 100000\n");
    t.put("cg/test/memory.max", "16384\n");
    t.put("cg/test/memory.events", "oom_kill 0\n");
    t.put(
        "cg/test/io.stat",
        "8:0 rbytes=1024 wbytes=4096 rios=2 wios=3\n",
    );
    let (a, b, code) = pair(&t, &["--cgroup", "test", "--fail-on-alert"], || {
        t.put("cg/test/cpu.stat", "usage_usec 300100\nnr_throttled 2\n");
        t.put("cg/test/memory.events", "oom_kill 1\n");
    });
    assert_eq!(code, 1);
    assert!(
        a.contains("\"quota_cores\":2.000000")
            && a.contains("\"memory_limit_pct\":50.000000")
            && a.contains("\"read_bytes\":1024")
    );
    assert!(b.contains("\"cpu_cores\":") && b.contains("new OOM kill activity"));
}

#[test]
fn group_limit_and_process_limit_are_explicit() {
    let t = Tree::new();
    cgroup_fixture(&t, "a", 100);
    cgroup_fixture(&t, "b", 200);
    let r = t.run(&[
        "--cgroups",
        "--max-cgroups",
        "1",
        "--format",
        "json",
        "--strict",
    ]);
    assert_eq!(r.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&r.stdout).contains("limited to 1 direct children"));
    for pid in [42, 43] {
        t.put(
            &format!("{pid}/stat"),
            &format!("{pid} (test) S 0 0 0 0 0 0 0 0 0 0 12 3 0 0 0 0 2 0 399\n"),
        );
    }
    let r = t.run(&[
        "--processes",
        "--max-processes",
        "1",
        "--format",
        "json",
        "--strict",
    ]);
    assert_eq!(r.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&r.stdout).contains("limited to 1 of 2"));
}

#[test]
fn fifo_is_rejected_without_blocking() {
    let t = Tree::new();
    let fifo = t.0.join("loadavg");
    assert!(Command::new("mkfifo")
        .arg(&fifo)
        .status()
        .unwrap()
        .success());
    let mut child = Command::new(env!("CARGO_BIN_EXE_rox"))
        .arg("--proc-root")
        .arg(&t.0)
        .args(["--scheduler", "--format", "json"])
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(3);
    while child.try_wait().unwrap().is_none() {
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            panic!("collector blocked on fixture FIFO");
        }
        thread::sleep(Duration::from_millis(10));
    }
    let output = child.wait_with_output().unwrap();
    assert!(String::from_utf8_lossy(&output.stdout).contains("non-regular source refused"));
}

#[test]
fn bounded_warning_retention_does_not_hide_partial_status() {
    let t = Tree::new();
    t.put(
        "diskstats",
        &format!("8 0 sda 1 2 3 4 5 6 7 8 9 10 11\n{}", "bad\n".repeat(220)),
    );
    let r = t.run(&["--disks", "--strict", "--format", "json"]);
    assert_eq!(r.status.code(), Some(1));
    let out = String::from_utf8_lossy(&r.stdout);
    assert!(
        out.contains("\"warning_count\":220")
            && out.contains("\"warnings_omitted\":20")
            && out.contains("\"state\":\"partial\"")
    );
}

#[test]
fn oversized_file_is_not_parsed_as_partial_contents() {
    let t = Tree::new();
    t.put("loadavg", &"0".repeat(4 * 1024 * 1024 + 1));
    let r = t.run(&["--scheduler", "--format", "json"]);
    assert_eq!(r.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&r.stdout).contains("source exceeds read limit"));
}

#[test]
fn alternate_proc_root_does_not_read_live_cgroups_or_sysfs() {
    let t = Tree::new();
    t.put("diskstats", "8 0 sda 1 2 3 4 5 6 7 8 9 10 11\n");
    let r = Command::new(env!("CARGO_BIN_EXE_rox"))
        .arg("--proc-root")
        .arg(&t.0)
        .args(["--disks", "--cgroups", "--format", "json", "--strict"])
        .output()
        .unwrap();
    assert_eq!(r.status.code(), Some(1));
    let out = String::from_utf8_lossy(&r.stdout);
    assert!(out.contains("live cgroups were not read")&&out.contains("\"scope\":{\"proc\":\"alternate\",\"cgroups\":\"not_collected\",\"sysfs\":\"not_collected\"}"));
}
