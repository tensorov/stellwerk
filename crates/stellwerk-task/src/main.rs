#![forbid(unsafe_code)]
use clap::Parser;
use stellwerk_task::cli::{self, Cli};

fn main() {
    if let Some(code) = stellwerk_task::m5::sandbox_landlock::run_if_helper() {
        std::process::exit(code);
    }
    std::process::exit(cli::run(Cli::parse()));
}
