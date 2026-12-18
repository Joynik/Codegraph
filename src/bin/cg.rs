//! Cargo installs binaries, so delegate to the sibling executable without a shell.
//! Release archives and Homebrew use a relative symlink instead.
use std::{env, io, os::unix::process::CommandExt, process::Command};

fn main() -> io::Result<()> {
    let binary = env::current_exe()?.with_file_name("codegraph");
    Err(Command::new(binary)
        .arg0("cg")
        .args(env::args_os().skip(1))
        .exec())
}
