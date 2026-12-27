mod cli;
mod commands;
mod run;

use std::process;

use clap::Parser;
use localscribe_protocol::AppError;

use crate::cli::Cli;

fn main() {
    let cli = Cli::parse();
    let json = cli.json;
    match commands::run_command(&cli) {
        Ok(code) => process::exit(code),
        Err(error) => {
            if json {
                print_json_error(&error);
            } else {
                eprintln!("error: {error}");
            }
            process::exit(1);
        }
    }
}

fn print_json_error(error: &AppError) {
    match serde_json::to_string(error) {
        Ok(line) => println!("{line}"),
        Err(_) => eprintln!("error: {error}"),
    }
}
