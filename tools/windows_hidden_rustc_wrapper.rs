//! Preserve the Cargo compiler-wrapper contract without opening a Windows console.
#![windows_subsystem = "windows"]

use std::os::windows::process::CommandExt;
use std::process::{Command, Stdio};

fn main() {
    let mut args = std::env::args_os().skip(1);
    let Some(compiler) = args.next() else {
        eprintln!("windows_hidden_rustc_wrapper: expected compiler as first argument");
        std::process::exit(2);
    };
    let result = Command::new(compiler)
        .args(args)
        .stdin(Stdio::inherit())
        .stdout(Stdio::inherit())
        .stderr(Stdio::inherit())
        .creation_flags(0x0800_0000) // CREATE_NO_WINDOW; retain inherited env and cwd.
        .status();
    match result {
        Ok(status) => std::process::exit(status.code().unwrap_or(1)),
        Err(error) => {
            eprintln!("windows_hidden_rustc_wrapper: {error}");
            std::process::exit(1);
        }
    }
}
