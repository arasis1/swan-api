//! Process-local GUI Git forwarding proxy; REAL_GIT is captured before PATH changes.
#![windows_subsystem = "windows"]

use std::os::windows::process::CommandExt;
use std::path::Path;
use std::process::{Command, Stdio};

fn main() {
    let Some(real_git) = std::env::var_os("REAL_GIT") else {
        eprintln!("windows_hidden_git_proxy: REAL_GIT is required");
        std::process::exit(2);
    };
    if !Path::new(&real_git).is_absolute() {
        eprintln!("windows_hidden_git_proxy: REAL_GIT must be absolute");
        std::process::exit(2);
    }
    let status = Command::new(real_git)
        .args(std::env::args_os().skip(1))
        .stdin(Stdio::inherit())
        .stdout(Stdio::inherit())
        .stderr(Stdio::inherit())
        .creation_flags(0x0800_0000) // CREATE_NO_WINDOW; inherit environment and cwd.
        .status();
    match status {
        Ok(status) => std::process::exit(status.code().unwrap_or(1)),
        Err(error) => {
            eprintln!("windows_hidden_git_proxy: {error}");
            std::process::exit(1);
        }
    }
}
