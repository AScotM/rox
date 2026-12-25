# Changelog

## 2.0.0

- Preserve the existing CLI and standard-library-only approach; reorganize
  collection into focused Rust modules.
- Use resource identity separate from display name. Incorporate PID/start,
  block major/minor and optional diskseq, cgroup directory generation, and
  CPU/IRQ topology and descriptor hints.
- Suppress incompatible, reset and boot-crossing rates. Keep process
  rename continuity; confirm RSS belongs to the same PID generation.
- Validate source records, reject duplicate PSI/resource identities and
  incomplete interrupt CPU columns, and distinguish missing evidence from
  zero activity.
- Bound filesystem reads and enumeration, refuse non-regular sources and
  path escapes, and avoid silently mixing alternate proc roots with live
  cgroups/sysfs.
- Expand CPU, memory/reclaim, block I/O, and cgroup v2 diagnostics.
- Introduce schema 2 collection scope, completeness, warning counts,
  measured intervals, rate states and optional omissions.
- Group terminal cgroup views; improve coverage and raw counter labeling.
- Preserve JSON and CSV core fields while adding resource identity and
  coverage; group Prometheus metric families with TYPE and identity labels.
- Add strict and fail-on-alert exit behavior and configurable collection caps.
- Keep GPLv3-or-later licensing, Cargo.lock, Makefile, and editable documentation.

### Release validation

- Rust 1.100.0 / Cargo 1.100.0: 38 automated tests.
- Debug and release tests, release build, rustfmt and Clippy (warnings denied).
- Native Linux two-sample monitoring and JSON/CSV/Prometheus smoke tests.
- Live PSI and cgroup v2 sources were unavailable in the test environment;
  the new collectors and rate-generation cases were validated with fixtures.
  Fedora/Rawhide hardware integration and a live systemd cgroup hierarchy
  remain target-host validation.
