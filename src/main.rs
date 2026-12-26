//! Adaptador de CLI de CBZForge.
//!
//! Toda la lógica de negocio vive en la biblioteca (`src/lib.rs`). Este
//! módulo solo parsea argumentos, ejecuta la aplicación y mapea el resultado
//! a un código de salida.

use cbzforge::{exit_code, run};
use cbzforge::cli::Args;
use clap::Parser;

fn main() {
    let args = Args::parse();
    let code = exit_code(run(&args));
    std::process::exit(code);
}
