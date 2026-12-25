# Rox 2.0.0

A read-only Linux resource pressure and activity monitor written in Rust.
Rox combines PSI, scheduler activity, memory reclaim, block I/O, interrupts,
process activity and cgroup v2 resource measurements in a terminal dashboard
and machine-readable reports.

Designed for Fedora, Fedora Rawhide and RHEL-family systems. Uses the Rust
standard library only: no external crates, daemon, network access or
privileged host interface.

## Build and run

Requires Linux, Cargo, a system linker, and Rust 1.85 or newer. This release
was validated with the Rust 1.100.0 toolchain. On Fedora or a RHEL-family
system that provides a compatible toolchain, install the build tools with
`sudo dnf install rust cargo gcc`.

```bash
rustc --version
cargo test --locked --offline
cargo build --release --locked --offline
./target/release/rox --version
./target/release/rox
./target/release/rox --watch
```

The Makefile offers equivalent targets:

```bash
make test
make
make lint     # requires Clippy
make fmt      # requires rustfmt
```

Run as an ordinary user. Process visibility depends on procfs permissions.
For an optional user-local installation:

```bash
install -Dm755 target/release/rox "$HOME/.local/bin/rox"
```

## Typical investigations

```bash
./target/release/rox --pressure --scheduler --watch --interval 1
./target/release/rox --memory --analyze --memory-warn 85
./target/release/rox --disks --interrupts --count 3 --interval 1
./target/release/rox --processes --top 10 --watch
./target/release/rox --cgroups
./target/release/rox --cgroup system.slice --cgroup user.slice --watch
./target/release/rox --cgroups --max-cgroups 128 --top 8 --watch
./target/release/rox --analyze --psi-warn 5 --cpu-warn 80 --count 2
./target/release/rox --pressure --strict --fail-on-alert --format json
```

The seven original collectors and their options remain available.

| Section | Evidence |
| --- | --- |
| `--pressure` | CPU, memory and I/O PSI some/full averages and total stall microseconds |
| `--scheduler` | Load averages, visible CPUs, per-component CPU counters, measured busy/idle/iowait/steal percentages, context switches, forks, runnable/blocked tasks |
| `--memory` | RAM, swap, dirty/writeback, slab, faults, reclaim, compaction, OOM kills and buddy allocator evidence |
| `--disks` | Major/minor, optional disk sequence, request/byte/sector counters, I/O time, in-flight work, measured busy time and average request time |
| `--interrupts` | Validated hardware IRQ and softirq CPU-column counts |
| `--processes` | PID/start identity, mutable command name, CPU ticks, thread count and RSS |
| `--cgroups` | Cgroup v2 CPU usage/quota/throttling, memory and swap limits, memory events, pids, per-device I/O and local PSI |

## Sampling and dashboard

The default is one snapshot. `--watch` repeats until stopped;
`--count N` stops after N samples. `--interval SEC` is the pause between
samples, from 0.1 to 3600 seconds (default 2). Collection and rendering
add time. Rates use the actual monotonic time between sample starts,
not the requested pause. Snapshots are not atomic.

The first sample shows raw counters. Later samples display measured rates
with a /s suffix when a valid baseline exists. A raw marker indicates
a cumulative counter without a valid measured rate for that interval.
CPU busy percentage requires two compatible samples.

An interactive watch is enabled only with terminal input and output and
a TERM value other than dumb. Type a command and press Enter; a command
refreshes the sample. Focus changes the display while collecting the
sections originally selected on the command line.

| Command | View |
| --- | --- |
| 0 | Overview or all selected sections |
| 1 | CPU, memory and I/O pressure |
| 2 | CPU and scheduler |
| 3 | RAM, swap, reclaim and free blocks |
| 4 | Block devices |
| 5 | Interrupts and softirqs |
| 6 | Processes |
| 7 | Cgroup v2 |
| a | Toggle threshold details |
| q | Quit |

The overview reports collection duration, measured interval, source coverage,
rate gaps and alerts. Ctrl+C also stops sampling. Redirected output contains
no screen-clearing sequences. `--history N` retains up to 120 percentage
samples (default 24), with a dash for a missing reading.

`--top N` limits terminal process, disk and interrupt rankings (default 5).
Cgroups are grouped by their actual group identity; the terminal shows the
top groups by CPU activity or otherwise memory usage, with up to ten
additional I/O rows per group depending on the top setting. JSON, CSV and
Prometheus include all retained measurements.

## Measurement semantics

### Counter identities and rates

Rox subtracts integer counters before converting a delta to floating point.
A counter decrease or absent baseline never means zero activity. When an
available boot ID changes or disappears, all rates for the interval are
suppressed. If boot IDs are unavailable in both samples, rates are marked
`compared_boot_unverified`.

- **CPU:** Visible CPU identifiers and component counters guard aggregate
  ratios. CPU busy excludes idle and I/O wait and includes steal time.
  Guest ticks are already included in user/nice and are not added again.
  Changed CPUs or decreasing CPU components suppress aggregate CPU rates.
- **Disks:** Major/minor and, where available, sysfs diskseq distinguish
  device generations. Otherwise major/minor plus name is a best-effort
  identity. Sectors are 512-byte accounting units, independent of physical
  sector size. Whole disks and partitions can both appear; summing their
  counters may double count. I/O busy derives from io_ms, and average
  read/write time is computed only with a positive measured completion
  rate. These are accounting estimates, not device saturation guarantees.
- **IRQ:** Normal rows require every advertised CPU column. ERR and MIS
  global counters have separate one-count semantics. CPU layout and the
  remaining descriptor are conservative identity hints.
- **Processes:** PID and kernel start ticks form the identity, not comm.
  Renaming a process therefore preserves its CPU baseline. RSS requires
  a second start-time check after reading status. Exits can still race
  with collection; raw process observations are not an atomic snapshot.
- **Cgroups:** Path plus directory device/inode identifies a group
  generation. A changed directory during collection causes those rows to
  be discarded. CPU usage in cores is usage_usec per elapsed second
  divided by one million. Quota utilization requires the same finite
  quota in both snapshots; a value above 100 may reflect burst or
  non-atomic accounting. Parent measurements include descendants and
  should not be blindly summed. Per-device I/O uses major/minor and group
  identity, without a separate disk-generation marker.

The first snapshot ranks processes by RSS and disks/interrupts by raw
cumulative activity; later snapshots prioritize measured rates over rows
lacking baselines. Identity hints cannot prove that a resource has not
been removed and recreated with the same identifiers between snapshots.
The collectors do not provide forensic-grade atomic or authenticated
resource identity.

### Pressure, memory and reclaim

- **PSI:** some means at least one task was stalled; full describes stalls
  of all non-idle tasks in scope. System CPU full is retained as raw
  evidence but is not a useful pressure indicator. Averages cover 10,
  60 and 300 seconds. Cumulative stall_us uses microseconds; measured
  stall_interval_pct is derived when the observed rate lies within 0..100%.
- **RAM:** unavailable_pct is 100 × (1 − MemAvailable/MemTotal), an estimate
  of memory not immediately available, not an exact application RSS total.
  Swap usage uses SwapTotal/SwapFree when nonzero and consistent.
- **Reclaim:** measured reclaim percentages compare steal rate to scan
  rate only for positive denominators and consistent deltas. Buddy free
  pages are calculated by block order with checked arithmetic.
  below_order4_pct is the portion of free pages in blocks smaller than
  16 pages. This is a fragmentation clue, not an allocation prediction.
- **Cgroup memory and pids:** finite maxima are represented as numeric
  limits; the kernel's max sentinel has a separate unlimited indicator.
  Missing controller fields are not replaced with zeros.

## Coverage, sampling limits and thresholds

The JSON schema 2 report describes the requested collection scope and
collector coverage independently of the values shown.

- **complete:** At least one row was collected and no required-source
  warnings occurred for that section.
- **partial:** Some data is available, but at least one source, malformed
  record or collection cap prevented full requested coverage.
- **unavailable:** No usable measurement rows for a requested section.

Optional controller fields and unsupported disk-generation metadata
increment optional omission counts. Selected row-level omissions are also
listed in JSON. Normal process exit races are reported as diagnostics,
not automatically treated as an inaccessible procfs source.

Warning counts are independent of the retained first 200 warning strings.
Malformed records and duplicate identities are never silently substituted
with zero or overwritten by a duplicate.

### Options

| Option | Default | Description |
| --- | --- | --- |
| `--format` | table | table, json, csv, prometheus |
| `--watch` | false | Continuous sampling |
| `--interval` | 2 | Seconds to pause between samples |
| `--count` | 1 | Finite sample count; implies watch |
| `--top` | 5 | Terminal ranking/group limit |
| `--history` | 24 | Trend sample count, max 120 |
| `--analyze` | false | Show threshold details |
| `--psi-warn` | 10 | PSI some avg10 threshold (%) |
| `--memory-warn` | 90 | RAM unavailable threshold (%) |
| `--cpu-warn` | 90 | CPU busy threshold (%) |
| `--strict` | false | Exit 1 for any incomplete requested sample |
| `--fail-on-alert` | false | Exit 1 for any threshold alert |
| `--max-processes` | 32768 | PID inspection cap, max 131072 |
| `--max-cgroups` | 64 | Direct child cap (plus root), or explicit group cap; max 1024 |
| `--cgroup PATH` | none | Relative cgroup path; repeatable; use . for root |
| `--proc-root DIR` | /proc | Explicit procfs/fixture root |
| `--cgroup-root DIR` | /sys/fs/cgroup | Explicit cgroup v2/fixture root |
| `--sys-root DIR` | /sys with live proc | Optional disk generation metadata root |

Equality triggers threshold alerts. Measured increases in system or cgroup
OOM kill counters also trigger alerts. On the first sample, cumulative OOM
history is not treated as a new event.

Exit codes:

- **0:** At least one usable sample, unless a requested strict/alert
  condition failed.
- **1:** No usable sample, output error, incomplete collection with
  --strict, or alert with --fail-on-alert.
- **2:** Invalid command-line arguments.

For finite watches, strict/fail-on-alert considers every collected sample
and returns the result after the watch completes. With a continuous
interactive watch, quit to receive the accumulated exit status.

### Filesystem boundaries

Rox uses bounded, read-only access. Resolved paths must remain beneath
their selected canonical root. Non-regular sources are refused, regular
files are opened nonblocking and their descriptor identity is checked.
General source files are limited to 4 MiB, small sources to 64 KiB,
directory enumeration to 131,072 entries, and a sample to 150,000 rows.
Collection caps are surfaced as incomplete coverage.

When an alternate proc root is supplied, disk sysfs and live cgroups are
not read implicitly; provide explicit --sys-root and --cgroup-root if
needed. The JSON scope indicates the selected live or alternate roots
without embedding their absolute paths. In containers, live procfs,
cgroups and sysfs can still describe different namespaces.

Use trusted, quiescent Linux trees or fixtures. Canonicalization and
descriptor checks are not a security sandbox against concurrent hostile
path replacement, bind mounts or hard links. Nonblocking flags cannot
guarantee that all kernel pseudo-file reads return immediately. No device,
kernel setting, service or cgroup controller is intentionally modified.

## Exports

```bash
./target/release/rox --format json > snapshot.json
./target/release/rox --format json --count 10 --interval 1 > samples.jsonl
./target/release/rox --memory --format csv --count 5 > memory.csv
./target/release/rox --pressure --scheduler --format prometheus > rox.prom
```

- **JSON:** One object per sample, schema 2, timestamp_ms, source scope,
  collection state/counters, rate_state, measured elapsed_seconds and
  collection_ms, warnings and alerts. Rows retain the original section,
  name, values, per_second fields; identity, group and missing are additive.
  Rate gaps count rows without a baseline or individual unmatched/reset
  counters; CPU aggregate suppression is counted as a single gap.
- **CSV:** One header, one row per metric. The original columns remain
  first; identity, group and sample_state are appended.
- **Prometheus:** A single raw snapshot with grouped metric families,
  _total suffixes for counters, TYPE declarations, coverage gauges, and
  both source and identity labels. Version 2 changes label sets: review
  recording rules and dashboards. Mutable names remain part of the source
  label, so renames can create new Prometheus time series even though
  Rox's own rate calculation uses the stable identity.

Use monitoring-server rate functions for Prometheus counters; the raw
snapshot does not contain two-sample CPU percentages. CSV/Prometheus
diagnostics go to stderr, not the machine-readable output. JSON carries
the diagnostics itself. Process names and cgroup paths can have high
cardinality and contain sensitive metadata; select required sections and
review exported values before sharing. Treat raw CSV labels as text when
opening untrusted input in spreadsheet software.

## Editing guide

| File | Responsibility |
| --- | --- |
| src/main.rs | Sampling, interactive input, exit status |
| src/options.rs | Command-line options and scope |
| src/filesystem.rs | Bounded, root-confined source readers |
| src/collect.rs | Collection orchestration and validated integer fields |
| src/scheduler.rs | CPU, load and scheduler |
| src/memory.rs | RAM, reclaim and buddy allocator |
| src/devices.rs | Block I/O and interrupts |
| src/processes.rs | PID/start identity and process observations |
| src/pressure.rs | PSI parser and duplicate rejection |
| src/cgroups.rs | Cgroup v2 resource and generation checks |
| src/model.rs | Typed values, rate derivation, coverage and trends |
| src/output.rs | Dashboard, JSON, CSV and Prometheus |
| tests/cli.rs | CLI regression fixtures |

The tests use temporary Linux-format fixtures, including FIFO and symlink
boundary tests, and require no privileged operations. On Linux, the
FIFO fixture test uses mkfifo from coreutils.

```bash
cargo fmt --all -- --check
cargo test --release --locked --offline
cargo clippy --locked --offline --all-targets -- -D warnings
```

## License

GNU General Public License, version 3 or (at your option) any later
version. See LICENSE.
