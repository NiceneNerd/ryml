//! Per-phase gate command.
//!
//! Usage: `cargo run -p gate -- <command>`
//!
//! | command    | what it runs |
//! |---|---|
//! | `phase-0`  | every Phase 0 gate check |
//! | `scan`     | the Part-A AI-code-smell scanner over the tracked tree |
//! | `pin`      | the C++ oracle submodule pin check |
//! | `unsafe`   | `forbid(unsafe_code)` presence in first-party crates |
//! | `package`  | publish-readiness of `crates/ryml` (local checks only) |

#![forbid(unsafe_code)]

mod checks;
mod scan;
mod util;

use std::process::ExitCode;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let Some(cmd) = args.first() else {
        eprintln!("usage: gate <phase-0|scan|pin|unsafe|package>");
        return ExitCode::from(2);
    };
    let result = match cmd.as_str() {
        "phase-0" => checks::phase0(),
        "scan" => scan::scan_files(),
        "pin" => checks::check_pin(),
        "unsafe" => checks::check_unsafe(),
        "package" => checks::check_package(),
        other => Err(format!("unknown command: {other}")),
    };
    match result {
        Ok(()) => {
            println!("gate: OK");
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("gate: FAILED: {e}");
            ExitCode::FAILURE
        }
    }
}
