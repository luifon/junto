//! The native messaging host of the Junto browser extension (ADR 0738). Chrome starts it;
//! it relays the messages of the extension to the running Junto client of this user.

use std::process::ExitCode;

fn main() -> ExitCode {
    let root = match junto_client_core::paths::data_dir_of_this_user() {
        Ok(root) => root,
        Err(error) => {
            eprintln!("junto-browser-host: {error}");
            return ExitCode::FAILURE;
        }
    };
    match junto_client_core::browser::host::run(
        std::io::stdin(),
        std::io::stdout(),
        root,
        junto_client_core::browser::host::ATTEMPT_INTERVAL,
        std::env::current_exe()
            .ok()
            .map(|program| program.with_file_name(junto_client_core::browser::STOP_MARK)),
    ) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("junto-browser-host: {error}");
            ExitCode::FAILURE
        }
    }
}
