//! Signs and checks the update manifest. The command line, messages and output are those of the .NET tool
//! of 1.x, so that the release scripts can use either.

mod command;
mod files;
mod json;
#[cfg_attr(windows, path = "windows.rs")]
#[cfg_attr(not(windows), path = "other.rs")]
mod system;

use std::process::ExitCode;

fn main() -> ExitCode {
    // Text that is not valid Unicode, such as half a character in the notes, is an error like any other.
    let arguments: Result<Vec<String>, _> = std::env::args_os()
        .skip(1)
        .map(|argument| argument.into_string())
        .collect();
    let result = arguments
        .map_err(|_| command::Error::text("An argument is not valid text."))
        .and_then(|arguments| command::run(&arguments));
    match result {
        Ok(text) => {
            println!("{text}");
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("{error}");
            ExitCode::FAILURE
        }
    }
}
