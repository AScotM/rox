// SPDX-License-Identifier: GPL-3.0-or-later
//! Collection orchestration and small shared parsing helpers.

use crate::{
    filesystem::{Root, GENERAL_LIMIT, SMALL_LIMIT},
    model::{Row, Sample, Value},
    options::Options,
};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
};

pub fn read(
    s: &mut Sample,
    section: &'static str,
    root: &Root,
    name: impl AsRef<Path>,
    limit: usize,
) -> Option<String> {
    let path = name.as_ref();
    match root.read(path, limit) {
        Ok(value) => Some(value),
        Err(error) => {
            s.warn(section, format!("{}: {}", path.display(), error.message));
            None
        }
    }
}

pub fn optional(
    s: &mut Sample,
    section: &'static str,
    root: &Root,
    name: impl AsRef<Path>,
) -> Option<String> {
    let path = name.as_ref();
    match root.read(path, SMALL_LIMIT) {
        Ok(value) => Some(value),
        Err(error) => {
            if error.missing() {
                s.optional_missing(section, 1);
            } else {
                s.warn(section, format!("{}: {}", path.display(), error.message));
            }
            None
        }
    }
}

/// Parse recognized integer fields. Duplicate keys are ambiguous; never
/// overwrite them with the last occurrence. Unknown fields are forward
/// compatible. The caller decides which fields are required for its source.
pub fn pairs(
    s: &mut Sample,
    section: &'static str,
    source: &str,
    text: &str,
    fields: &[(&str, &'static str)],
    row: &mut Row,
    counters: bool,
) {
    let mut found = BTreeMap::new();
    let mut seen = BTreeSet::new();
    let mut malformed = 0usize;
    for line in text.lines() {
        let mut words = line.split_whitespace();
        let Some(key) = words.next() else { continue };
        let Some((_, name)) = fields.iter().find(|(k, _)| *k == key.trim_end_matches(':')) else {
            continue;
        };
        if !seen.insert(*name) {
            found.remove(name);
            malformed += 1;
            continue;
        }
        match words.next().and_then(|v| v.parse::<u64>().ok()) {
            Some(n) => {
                found.insert(*name, n);
            }
            None => {
                malformed += 1;
            }
        }
    }
    for (name, value) in found {
        row.put(
            name,
            if counters {
                Value::Counter(value)
            } else {
                Value::Count(value)
            },
        );
    }
    if malformed != 0 {
        s.warn(
            section,
            format!("{source}: {malformed} malformed or duplicate field(s)"),
        );
    }
}

pub fn parse_scalar(
    s: &mut Sample,
    section: &'static str,
    source: &str,
    value: &str,
) -> Option<u64> {
    match value.trim().parse::<u64>() {
        Ok(v) => Some(v),
        Err(_) => {
            s.warn(section, format!("{source}: malformed integer"));
            None
        }
    }
}

pub fn capture(opt: &Options) -> Sample {
    let mut s = Sample::new();
    for &section in &crate::options::SECTIONS {
        if opt.enabled(section) {
            s.begin(section);
        }
    }

    let proc_requested = crate::options::SECTIONS
        .iter()
        .any(|name| *name != "cgroups" && opt.enabled(name));
    let group_root = opt.effective_group_root();
    if proc_requested {
        s.proc_scope = if opt.proc_root == Path::new("/proc") {
            "live"
        } else {
            "alternate"
        };
    }
    if opt.enabled("cgroups") {
        s.cgroup_scope = match group_root {
            Some(p) if p == Path::new("/sys/fs/cgroup") => "live",
            Some(_) => "alternate",
            None => "not_collected",
        };
    }
    if opt.enabled("disks") {
        s.sys_scope = match opt.effective_sys_root() {
            Some(p) if p == Path::new("/sys") => "live",
            Some(_) => "alternate",
            None => "not_collected",
        };
    }
    let proc = Root::open(&opt.proc_root);
    if let Ok(root) = &proc {
        // A missing boot ID is possible in containers or fixtures. Without it
        // rates remain best effort; never substitute the host's ID.
        if proc_requested
            || opt.proc_root != Path::new("/proc")
            || group_root == Some(Path::new("/sys/fs/cgroup"))
        {
            s.boot_id = root
                .read("sys/kernel/random/boot_id", SMALL_LIMIT)
                .ok()
                .map(|v| v.trim().to_owned())
                .filter(|v| !v.is_empty() && v.len() <= 128);
        }
        if opt.enabled("pressure") {
            crate::pressure::system(&mut s, root);
        }
        if opt.enabled("scheduler") {
            crate::scheduler::collect(&mut s, root);
        }
        if opt.enabled("memory") {
            crate::memory::collect(&mut s, root);
        }
        if opt.enabled("disks") {
            let sys = opt
                .effective_sys_root()
                .and_then(|path| match Root::open(&path) {
                    Ok(root) => Some(root),
                    Err(error) => {
                        if opt.sys_root.is_some() {
                            s.warn("disks", format!("sysfs root: {}", error.message));
                        }
                        None
                    }
                });
            crate::devices::disks(&mut s, root, sys.as_ref());
        }
        if opt.enabled("interrupts") {
            crate::devices::interrupts(&mut s, root);
        }
        if opt.enabled("processes") {
            crate::processes::collect(&mut s, root, opt.max_processes);
        }
    } else {
        for section in [
            "pressure",
            "scheduler",
            "memory",
            "disks",
            "interrupts",
            "processes",
        ] {
            if opt.enabled(section) {
                s.warn(section, "proc root unavailable");
            }
        }
    }
    if opt.enabled("cgroups") {
        if let Some(path) = group_root {
            match Root::open(path) {
                Ok(root) => crate::cgroups::collect(&mut s, &root, opt),
                Err(error) => s.warn(
                    "cgroups",
                    format!("cgroup root unavailable: {}", error.message),
                ),
            }
        } else {
            s.warn("cgroups","alternate proc root requires an explicit --cgroup-root; live cgroups were not read");
        }
    }
    s.finish();
    s
}

pub fn general(s: &mut Sample, section: &'static str, root: &Root, name: &str) -> Option<String> {
    read(s, section, root, name, GENERAL_LIMIT)
}
