//! Synchronous, scriptable companion. Never opens the GUI or a UAC prompt.
use pirogue::{cli, files::clean};
use std::{io, process::ExitCode};

fn main() -> ExitCode {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    match pirogue::initialize_process().and_then(|()| cli::run(&args)) {
        Ok(status) => ExitCode::from(status),
        Err(e) if e.kind() == io::ErrorKind::BrokenPipe => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("piro • {}", clean(&e.to_string()));
            ExitCode::from(if e.kind() == io::ErrorKind::InvalidInput {
                2
            } else {
                1
            })
        }
    }
}
