# Rox 1.0.0

A read-only Linux resource monitor written in Rust. Rox combines pressure stall
information (PSI), cgroup v2 usage, scheduler counters, memory reclaim, block
I/O, interrupts and process activity. It reads kernel files directly and uses
only the Rust standard library. No daemon, external crates or network access
are required.

## Build and run

Use Rust 1.85 or newer, Cargo and a system linker. On Fedora or a RHEL-family
system with a suitable Rust toolchain in the enabled repositories, install the
build tools with `sudo dnf install rust cargo gcc`. Check `rustc --version`.

```bash
cargo test --locked --offline
cargo build --release --locked --offline
./target/release/rox --help
./target/release/rox
./target/release/rox --watch
```

Run as an ordinary user. Process visibility depends on procfs permissions.
Rox does not change kernel settings, control services or write cgroup files.
For an optional user-local installation, run
`install -Dm755 target/release/rox "$HOME/.local/bin/rox"`.

## Investigate a busy machine

```bash
./target/release/rox --pressure --scheduler --watch --interval 1
./target/release/rox --memory --analyze --memory-warn 85
./target/release/rox --disks --interrupts --count 3 --interval 1
./target/release/rox --processes --top 10 --watch
./target/release/rox --cgroups
./target/release/rox --cgroup system.slice --cgroup user.slice --watch
./target/release/rox --analyze --psi-warn 5 --cpu-warn 80 --count 2
```

The first sample shows cumulative counters. Subsequent tables show measured
rates with a /s suffix when a previous value is available. CPU busy percentage
requires two samples. A missing baseline or a counter decrease suppresses the
rate for that interval. Calculations use the monotonic time between sample
starts. Collection and rendering take additional time. Snapshots are not atomic.

The interactive overview requires terminal input and output and a TERM value
other than dumb. Type a command and press Enter. Each command refreshes the
sample. A focused view changes the display while collecting the sections
selected on the command line.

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

Ctrl+C also stops sampling. Redirected output contains no screen clearing
codes. Use --count N to stop after N samples. --interval defaults to two
seconds and accepts 0.1 to 3600. --history keeps 24 percentage samples by
default, up to 120. Trend symbols run from a dot at zero through 1 to 9 in
ten-point steps to # at 100%, rounded to the nearest step. A dash marks a gap.

## Reading the numbers

- **PSI** reads /proc/pressure/{cpu,memory,io}. Some means at least one task
  was stalled. Full describes a stall of all non-idle tasks in scope. System
  CPU full is not a useful pressure indicator. Averages cover 10, 60 and
  300 seconds. stall_us counts microseconds. The alert uses some avg10 only.
- **Scheduler** reads /proc/stat and /proc/loadavg. CPU busy excludes idle
  and I/O wait and includes steal time. Guest fields are already included in
  user and nice. Load averages are task counts, not percentages.
- **Memory** uses 100 × (1 − MemAvailable / MemTotal). Reclaim counters come
  from /proc/vmstat. The buddy allocator view reports the largest available
  order and the percentage of free pages in blocks smaller than 16 pages.
  This is a fragmentation clue. It cannot predict an allocation failure.
- **Disks** shows requests, 512-byte sectors, I/O milliseconds and current
  in-flight requests from /proc/diskstats. Both whole devices and partitions
  may appear. Summing them can double count work.
- **Interrupts** sums CPU columns for each IRQ and softirq vector.
- **Processes** shows resident memory in KiB, thread count and CPU ticks.
  The first sample ranks by RSS and later samples prioritize measured CPU
  ticks per second. PID, command name and start ticks identify each row.
  Names are shortened in text output. Processes can exit between file reads.
- **Cgroups** reads cpu.stat, memory.current, pids.current and local pressure
  files when available. The default scan covers the root and up to 64 direct
  children in name order. Use repeatable --cgroup paths relative to
  /sys/fs/cgroup for deeper groups, or --cgroup . for the root. Parent
  counters may include descendants. Missing controller fields are omitted.

The --top setting defaults to five processes, devices and interrupt sources
per section. Cgroup output allows up to seven rows per requested top slot.
Machine-readable formats include all collected rows.

## Thresholds and exports

The default alerts are 10% PSI some avg10, 90% unavailable RAM and 90% CPU
busy. Equality triggers an alert. The thresholds are starting points for
local tuning. A warning about a missing source describes unavailable data.
It does not mean zero pressure or a healthy system.

```bash
./target/release/rox --format json > snapshot.json
./target/release/rox --format json --count 10 --interval 1 > samples.jsonl
./target/release/rox --memory --format csv --count 5 > memory.csv
./target/release/rox --pressure --scheduler --format prometheus > rox.prom
```

JSON emits one object per sample with Unix milliseconds, warnings, alerts,
raw values and a separate per_second map. CSV writes one header and one row
per metric. Prometheus produces one text snapshot with raw cumulative counters
ending in _total. Use rate functions in the monitoring server to derive rates.
Process names and cgroup paths can produce many distinct labels. Select
specific sections for long-term collection. CSV and Prometheus diagnostics
go to stderr. --analyze controls additional terminal details.

Exit code 0 means at least one sample had data. Code 1 means no usable data
or an output failure. Code 2 means invalid arguments. Check source warnings
for partial coverage. In containers, procfs and cgroup namespaces can expose
different scopes. Use trusted Linux filesystems or trusted fixtures with
--proc-root and --cgroup-root.

## Editing guide

| File | Responsibility |
| --- | --- |
| src/main.rs | Sampling, terminal input and process exit codes |
| src/options.rs | CLI flags, defaults and validation |
| src/collect.rs | Scheduler, memory, disks, IRQ and process readers |
| src/pressure.rs | PSI and cgroup v2 readers |
| src/model.rs | Measurements, differences, rankings, alerts and history |
| src/output.rs | Dashboard, tables, JSON, CSV and Prometheus |
| tests/cli.rs | CLI integration tests with temporary Linux-format fixtures |

Unit tests live alongside the model. The checked-in Cargo.lock allows a
reproducible dependency selection. Use `cargo fmt` after editing if rustfmt
is installed, then run `cargo test --release --locked --offline`.

## License

GNU GPL version 3 or later. See LICENSE.
