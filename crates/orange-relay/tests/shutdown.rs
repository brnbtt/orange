//! Runs the real relay process, because signals cannot be tested in-process.
#![cfg(unix)]

use std::io::{BufRead, BufReader, Read};
use std::process::{Command, Stdio};

/// Containers stop the relay with SIGTERM. Unhandled, it was ignored in
/// production (process 1) and lost the minute of usage not yet logged.
#[test]
fn sigterm_stops_the_relay_cleanly_and_logs_the_unfinished_minute() {
    let mut relay = Command::new(env!("CARGO_BIN_EXE_orange-relay"))
        .env_clear()
        .env("PORT", "0")
        .env("ORANGE_USAGE_LOGS", "1")
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdout = BufReader::new(relay.stdout.take().unwrap());
    let mut line = String::new();
    while !line.contains("listening on") {
        line.clear();
        assert_ne!(
            stdout.read_line(&mut line).unwrap(),
            0,
            "relay exited early"
        );
    }
    // The signal handler is installed alongside the server, not before it.
    std::thread::sleep(std::time::Duration::from_millis(200));

    assert!(Command::new("kill")
        .args(["-TERM", &relay.id().to_string()])
        .status()
        .unwrap()
        .success());

    // Killed by the signal, there would be no exit code at all.
    let mut rest = String::new();
    stdout.read_to_string(&mut rest).unwrap();
    assert_eq!(relay.wait().unwrap().code(), Some(0), "{rest}");
    assert!(rest.contains("shutting down"), "{rest}");
    assert!(rest.contains("[orange_usage_v1] {"), "{rest}");
}
