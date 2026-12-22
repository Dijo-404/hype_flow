//! Runs the installed app as one systemd user service, so every helper shares its group.

use crate::process::run_command;
use std::{
    env,
    path::{Path, PathBuf},
    process::Command,
    time::Duration,
};

const UNIT: &str = "HypeFlow.service";
/// Set by the unit, so the service itself does not try to start the service again.
const INSIDE: &str = "HYPE_FLOW_SERVICE";

pub fn inside() -> bool {
    env::var_os(INSIDE).is_some()
}

fn unit_path() -> PathBuf {
    crate::config::data_dir()
        .with_file_name("systemd")
        .join("user")
        .join(UNIT)
}

/// Development builds and other prefixes must not start the installed app.
fn unit_runs(unit: &str, executable: &Path) -> bool {
    executable.to_str().is_some_and(|executable| {
        unit.lines()
            .any(|line| line == format!("ExecStart=\"{executable}\" --background"))
    })
}

/// Start the service when it is not running. The caller then forwards its command to it.
/// Without systemd or the unit, the caller becomes the app, as before.
pub fn start() {
    if inside() {
        return;
    }
    let installed = env::current_exe().is_ok_and(|executable| {
        std::fs::read_to_string(unit_path()).is_ok_and(|unit| unit_runs(&unit, &executable))
    });
    if !installed {
        return;
    }
    let started = run_command(
        Command::new("systemctl").args(["--user", "start", UNIT]),
        None,
        Duration::from_secs(15),
    );
    match started {
        Ok(output) if output.status.success() => {}
        Ok(output) => eprintln!(
            "Could not start {UNIT}: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        ),
        Err(error) => eprintln!("Could not start {UNIT}: {error:#}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_installed_binary_uses_the_service() {
        let unit = "[Service]\nExecStart=\"/home/me/.local/bin/hype-flow\" --background\n";
        assert!(unit_runs(unit, Path::new("/home/me/.local/bin/hype-flow")));
        assert!(!unit_runs(
            unit,
            Path::new("/home/me/hype_flow/target/debug/hype-flow")
        ));
        assert!(!unit_runs("", Path::new("/home/me/.local/bin/hype-flow")));
    }
}
