//! Small helpers shared by the gate checks.

use std::path::{Path, PathBuf};
use std::process::Command;

/// Every gate check returns `Res`; the top level prints and sets the exit code.
pub type Res<T> = Result<T, String>;

/// The cargo binary that built this gate (set by cargo at compile time).
pub fn cargo() -> &'static str {
    env!("CARGO")
}

/// Absolute path of the repository root.
pub fn repo_root() -> Res<PathBuf> {
    let out = run("git", &["rev-parse", "--show-toplevel"], &[])?;
    let trimmed = out.trim();
    if trimmed.is_empty() {
        return Err("git rev-parse --show-toplevel returned nothing".to_string());
    }
    Ok(PathBuf::from(trimmed))
}

/// Run a command in `cwd`, returning its stdout; a non-zero exit becomes an
/// error that includes both streams so CI logs are self-explanatory.
pub fn run_in(cwd: &Path, program: &str, args: &[&str], envs: &[(&str, &str)]) -> Res<String> {
    let mut cmd = Command::new(program);
    cmd.current_dir(cwd);
    cmd.args(args);
    for (k, v) in envs {
        cmd.env(k, v);
    }
    let output = cmd
        .output()
        .map_err(|e| format!("failed to spawn {program}: {e}"))?;
    if !output.status.success() {
        return Err(format!(
            "`{} {}` in {} exited with {}\n--- stdout ---\n{}\n--- stderr ---\n{}",
            program,
            args.join(" "),
            cwd.display(),
            output.status,
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr),
        ));
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

/// Run a command, returning its stdout; a non-zero exit becomes an error that
/// includes both streams so CI logs are self-explanatory.
pub fn run(program: &str, args: &[&str], envs: &[(&str, &str)]) -> Res<String> {
    let mut cmd = Command::new(program);
    cmd.args(args);
    for (k, v) in envs {
        cmd.env(k, v);
    }
    let output = cmd
        .output()
        .map_err(|e| format!("failed to spawn {program}: {e}"))?;
    if !output.status.success() {
        return Err(format!(
            "`{} {}` exited with {}\n--- stdout ---\n{}\n--- stderr ---\n{}",
            program,
            args.join(" "),
            output.status,
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr),
        ));
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}
