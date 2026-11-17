use std::process::ExitCode;

fn main() -> ExitCode {
    rui::cli::run(
        std::env::args_os(),
        &mut std::io::stdout(),
        &mut std::io::stderr(),
    )
}
