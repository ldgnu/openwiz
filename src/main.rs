use clap::Parser;
use openwiz::{
    cli::{Cli, run},
    exit_code,
};

fn main() {
    let cli = Cli::parse();
    if let Err(error) = run(cli) {
        eprintln!("openwiz: {error:#}");
        std::process::exit(exit_code(&error));
    }
}
