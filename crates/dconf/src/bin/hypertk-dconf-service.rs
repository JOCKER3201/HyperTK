//! HyperTK, no upstream counterpart: `hypertk-dconf-service`, the dconf
//! writer service.
//!
//! Usage: `hypertk-dconf-service [--address ADDRESS]` (default: the session
//! bus), `--version` prints `hypertk-dconf-service 0.0.1`, `--help`.

use std::process::ExitCode;

use hypertk_dconf::client::Bus;
use hypertk_dconf::paths::DconfPaths;
use hypertk_dconf::service::{self, ServiceOptions};

const USAGE: &str = "Usage: hypertk-dconf-service [--address ADDRESS]

The dconf writer service: owns ca.desrt.dconf on the session bus (or the bus
at ADDRESS) and writes the user's dconf databases.

Options:
  --address ADDRESS  connect to this D-Bus address instead of the session bus
  --version          print the version and exit
  --help             print this help and exit";

fn main() -> ExitCode {
    let mut bus = Bus::Session;
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--version" => {
                println!("hypertk-dconf-service {}", env!("CARGO_PKG_VERSION"));
                return ExitCode::SUCCESS;
            }
            "--help" | "-h" => {
                println!("{USAGE}");
                return ExitCode::SUCCESS;
            }
            "--address" => match args.next() {
                Some(address) => bus = Bus::Address(address),
                None => {
                    eprintln!("hypertk-dconf-service: --address needs a value\n\n{USAGE}");
                    return ExitCode::from(2);
                }
            },
            other => {
                if let Some(address) = other.strip_prefix("--address=") {
                    bus = Bus::Address(address.to_owned());
                } else {
                    eprintln!("hypertk-dconf-service: unknown argument {other:?}\n\n{USAGE}");
                    return ExitCode::from(2);
                }
            }
        }
    }
    let paths = match DconfPaths::from_env() {
        Ok(paths) => paths,
        Err(e) => {
            eprintln!("hypertk-dconf-service: {e}");
            return ExitCode::FAILURE;
        }
    };
    match service::run(ServiceOptions { paths, bus }, None) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("hypertk-dconf-service: {e}");
            ExitCode::FAILURE
        }
    }
}
