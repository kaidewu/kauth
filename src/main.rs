use std::process::ExitCode;

#[tokio::main]
async fn main() -> ExitCode {
    kauth::cli::run(std::env::args_os().skip(1).collect()).await
}
