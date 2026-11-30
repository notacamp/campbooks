//! The `campbooks` binary: reads the process, runs the command, exits with
//! its code.

#![forbid(unsafe_code)]

use std::process::ExitCode;

#[tokio::main]
async fn main() -> ExitCode {
    let code = campbooks_cli::execute(
        std::env::args_os().collect(),
        campbooks_cli::Runtime::from_process(),
    )
    .await;
    ExitCode::from(u8::try_from(code).unwrap_or(1))
}
