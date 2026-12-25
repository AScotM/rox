// SPDX-License-Identifier: GPL-3.0-or-later
mod cgroups;
mod collect;
mod devices;
mod filesystem;
mod memory;
mod model;
mod options;
mod output;
mod pressure;
mod processes;
mod scheduler;

use model::{History, Sample};
use options::{Options, SECTIONS};
use output::Display;
use std::io::{self, IsTerminal, Write};
use std::process::ExitCode;
use std::sync::mpsc::{self, Receiver};
use std::thread;

fn commands() -> Receiver<String> {
    let (tx, rx) = mpsc::sync_channel(8);
    thread::spawn(move || {
        for line in io::stdin().lines().map_while(Result::ok) {
            if tx.send(line.trim().to_owned()).is_err() {
                break;
            }
        }
    });
    rx
}

struct RunResult {
    any: bool,
    incomplete: bool,
    alerts: bool,
}

fn run(opt: Options) -> io::Result<RunResult> {
    let interactive = opt.format == "table"
        && opt.count != Some(1)
        && io::stdout().is_terminal()
        && io::stdin().is_terminal()
        && std::env::var("TERM").as_deref() != Ok("dumb");
    let mut display = Display {
        interactive,
        analyze: opt.analyze,
        focus: None,
        width: std::env::var("COLUMNS")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(92)
            .clamp(60, 180),
    };
    let mut input = interactive.then(commands);
    let mut history = History::new();
    let mut previous: Option<Sample> = None;
    let mut index = 0;
    let mut result = RunResult {
        any: false,
        incomplete: false,
        alerts: false,
    };
    loop {
        index += 1;
        let mut sample = collect::capture(&opt);
        if let Some(old) = &previous {
            sample.compare(old);
        }
        sample.analyze(&opt);
        model::remember(&mut history, &sample, opt.history);
        result.any |= !sample.rows.is_empty();
        result.incomplete |= sample.state() != "complete";
        result.alerts |= !sample.alerts.is_empty();
        if opt.format == "csv" || opt.format == "prometheus" {
            for warning in &sample.warnings {
                eprintln!("rox: {warning:?}");
            }
            if sample.warning_count > sample.warnings.len() {
                eprintln!(
                    "rox: {} additional warnings omitted",
                    sample.warning_count - sample.warnings.len()
                );
            }
            if sample.state() != "complete" {
                eprintln!("rox: collection {}", sample.state());
            }
            if display.analyze {
                for alert in &sample.alerts {
                    eprintln!("rox: {alert:?}");
                }
            }
        }
        let text = display.render(&sample, &opt, &history, index);
        io::stdout().write_all(text.as_bytes())?;
        io::stdout().flush()?;
        if opt.count == Some(index) {
            break;
        }
        previous = Some(sample);
        if let Some(rx) = &input {
            match rx.recv_timeout(opt.interval) {
                Ok(command) => match command.as_str() {
                    "q" | "quit" => break,
                    "a" => display.analyze = !display.analyze,
                    "0" => display.focus = None,
                    v => {
                        if let Ok(n @ 1..=7) = v.parse::<usize>() {
                            let section = SECTIONS[n - 1];
                            if opt.enabled(section) {
                                display.focus = Some(section);
                            }
                        }
                    }
                },
                Err(mpsc::RecvTimeoutError::Disconnected) => input = None,
                Err(mpsc::RecvTimeoutError::Timeout) => (),
            }
        } else {
            thread::sleep(opt.interval);
        }
    }
    Ok(result)
}

fn main() -> ExitCode {
    let options = match Options::parse(std::env::args().skip(1)) {
        Ok(opt) => opt,
        Err(e) => {
            eprintln!("rox: {e}. See --help.");
            return ExitCode::from(2);
        }
    };
    let strict = options.strict;
    let fail_on_alert = options.fail_on_alert;
    match run(options) {
        Ok(result)
            if result.any
                && !(strict && result.incomplete)
                && !(fail_on_alert && result.alerts) =>
        {
            ExitCode::SUCCESS
        }
        Ok(result) => {
            if !result.any {
                eprintln!("rox: no usable samples");
            } else if strict && result.incomplete {
                eprintln!("rox: strict mode detected incomplete collection");
            } else if fail_on_alert && result.alerts {
                eprintln!("rox: threshold alert detected");
            }
            ExitCode::FAILURE
        }
        Err(e) if e.kind() == io::ErrorKind::BrokenPipe => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("rox: {e}");
            ExitCode::FAILURE
        }
    }
}
