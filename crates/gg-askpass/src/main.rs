//! The helper git runs when it needs a password.
//!
//! git and ssh both ask by running a program with the prompt as its only
//! argument and reading the answer from its standard output. This one forwards
//! the prompt to the window over a unix socket and prints back whatever the
//! user typed, so the password exists only in two processes' memory and never
//! reaches a file or a command line.

use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;

fn main() {
    let prompt = std::env::args().nth(1).unwrap_or_else(|| "Password:".to_string());
    let Ok(socket) = std::env::var("NWGG_ASKPASS_SOCKET") else {
        eprintln!("nw-git-graph-askpass: no window to ask");
        std::process::exit(1);
    };

    match ask(&socket, &prompt) {
        Some(answer) => {
            // git reads one line; anything more would be taken as part of it.
            println!("{answer}");
        }
        None => {
            // A non-zero exit is how the helper says the user declined, which
            // git reports as an authentication failure rather than hanging.
            std::process::exit(1);
        }
    }
}

fn ask(socket: &str, prompt: &str) -> Option<String> {
    let mut stream = UnixStream::connect(socket).ok()?;
    // The protocol is one line each way, so a newline inside the prompt would
    // split it into two messages.
    writeln!(stream, "{}", prompt.replace('\n', " ")).ok()?;
    stream.flush().ok()?;

    let mut reply = String::new();
    BufReader::new(&stream).read_line(&mut reply).ok()?;
    let reply = reply.strip_suffix('\n').unwrap_or(&reply);
    // An empty reply means the dialog was cancelled.
    if reply.is_empty() { None } else { Some(reply.to_string()) }
}
