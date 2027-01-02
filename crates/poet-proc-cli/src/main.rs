//! The `poet-proc` command: runs a program under supervision and reports how it ended. It parses
//! arguments, calls the `poet-proc` libraries and prints the answer, following the command-line
//! rules of the principles: `--json` for scripts, errors with stable codes, and the exit codes they
//! name. Every decision is the libraries'.

mod error;
mod output;
mod schema;

use std::ffi::OsString;
use std::io::{self, Write};
use std::process::ExitCode;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use clap::{Parser, Subcommand};
use poet_proc::{serve_traced, serve_while_traced, Phase, Program, Start, Stderr, Stdout, Watch};
use poet_proc_probe::NetProbe;
use poet_proc_process::System;

use error::CliError;

/// The exit code when standard output is closed before everything was written.
const EXIT_OUTPUT_CLOSED: u8 = 141;

/// The exit code of a run that the user interrupted after its report was printed.
const EXIT_INTERRUPTED: u8 = 130;

/// The time between two checks of a service: whether it is ready, whether it still runs.
const EVERY: Duration = Duration::from_millis(50);

/// The root help ends with this: what the product is for, and how to start. A test checks that each
/// command in it parses, so it cannot go stale unseen.
const START_HERE: &str =
    "Start here: poet-proc runs a program, stops it and everything it started at a time limit, and
reports how it ended, how long it took and its peak memory.

  poet-proc run -- make test                          run a program, and report on standard error
  poet-proc run --timeout 10m -- make test            stop it after ten minutes
  poet-proc run --json -- make test                   the report as JSON on standard output
  poet-proc run --ready tcp:8080 -- python3 -m http.server 8080
      a server: say when it is ready, watch it until Ctrl-C or --timeout, then report
  poet-proc with --ready http://127.0.0.1:8080/ -- python3 -m http.server 8080 -- curl -s 127.0.0.1:8080
      keep a server for as long as a command runs against it, then stop it

`poet-proc schema` prints the JSON of every --json output, and every error code.";

/// What `--ready` takes, for its help.
const PROBE_HELP: &str = "Wait until the program is ready: tcp:PORT or tcp:HOST:PORT (ready when a connection opens; the host is 127.0.0.1 unless named), or http://HOST[:PORT][/PATH] (ready when a GET is answered with a 2xx status). An IPv6 host is written in brackets. `poet-proc schema` gives its pattern under input.ready_probe";

#[derive(Parser)]
#[command(
    name = "poet-proc",
    version,
    about = "Runs a program under supervision: a time limit, a stop of everything it started, and its peak memory",
    after_help = START_HERE
)]
struct Cli {
    /// Print the result, or the error, as JSON.
    #[arg(long, global = true)]
    json: bool,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Run a program, with no shell, and report its exit code, the time it took and its peak
    /// memory. Everything it starts is stopped when it ends. Without --json, the program's output
    /// goes to ours and the report to standard error; with --json, the report is the only thing on
    /// standard output. A program that ran is a success (exit 0) whatever its own exit code, which
    /// the report gives. With --ready, it is a server: poet-proc says when it is ready, watches it
    /// until it ends, --timeout passes or Ctrl-C, then stops it and reports what it and its group
    /// used; after Ctrl-C the report is printed and the exit code is 130. With --ready and --json,
    /// the server's standard output is discarded.
    Run {
        #[arg(long, value_name = "PROBE", help = PROBE_HELP)]
        ready: Option<String>,
        /// Stop the program, and everything it started, after this long: a number with ms, s, m or
        /// h, such as 500ms or 10m. Without it, there is no limit.
        #[arg(long, value_parser = parse_duration)]
        timeout: Option<Duration>,
        /// The program, then its arguments, after --.
        #[arg(required = true, last = true, value_name = "PROGRAM")]
        argv: Vec<OsString>,
    },
    /// Start a server, wait until it is ready, run a command against it, then stop the server and
    /// report on both. The server comes after the first --, the command after the second. The
    /// server's standard output is discarded, and its standard error is kept for the error of a
    /// server that is never ready. The command's output is ours, as with `run`. A command that ran
    /// is a success (exit 0) whatever its own exit code, which the report gives.
    With {
        #[arg(long, value_name = "PROBE", help = PROBE_HELP)]
        ready: String,
        /// Stop everything after this long, from the server's start: the wait, then the command.
        /// A number with ms, s, m or h. Without it, there is no limit.
        #[arg(long, value_parser = parse_duration)]
        timeout: Option<Duration>,
        /// Count server tokens including the program when the server also needs a literal --.
        #[arg(long)]
        server_argc: Option<usize>,
        /// The server and its arguments, then --, then the command and its arguments.
        #[arg(required = true, last = true, value_name = "SERVER -- COMMAND")]
        argv: Vec<OsString>,
    },
    /// Print the JSON Schema of every --json output and of what the commands read, with every error
    /// code. Always JSON, so a script or a model can read the interface from the program itself.
    Schema,
}

/// A duration as `--timeout` takes it: a whole number and a unit, `ms`, `s`, `m` or `h`.
fn parse_duration(text: &str) -> Result<Duration, String> {
    let split = text
        .find(|c: char| !c.is_ascii_digit())
        .ok_or_else(|| format!("'{text}' has no unit; use ms, s, m or h"))?;
    let (number, unit) = text.split_at(split);
    let number: u64 = number
        .parse()
        .map_err(|_| format!("'{text}' does not start with a whole number"))?;
    let too_large = || format!("'{text}' exceeds the supported time limit on this system");
    let duration = match unit {
        "ms" => Duration::from_millis(number),
        "s" => Duration::from_secs(number),
        "m" => Duration::from_secs(number.checked_mul(60).ok_or_else(too_large)?),
        "h" => Duration::from_secs(number.checked_mul(3600).ok_or_else(too_large)?),
        _ => return Err(format!("'{unit}' is not a unit; use ms, s, m or h")),
    };
    if duration.is_zero() {
        return Err("a time limit must be more than zero".to_string());
    }
    std::time::Instant::now()
        .checked_add(duration)
        .ok_or_else(too_large)?;
    Ok(duration)
}

fn main() -> ExitCode {
    let cli = match Cli::try_parse() {
        Ok(cli) => cli,
        Err(error) => return parse_failure(error, wants_json(std::env::args_os())),
    };
    let as_json = cli.json;
    let mut phase = Phase::Input;
    let mut delivery = Ok(());
    match run(cli.command, as_json, &mut phase, &mut delivery) {
        Ok(answer) => {
            if let Some(report) = &answer.report {
                // Without --json the report is for people, beside the program's own output.
                delivery = delivery.and_then(|()| forward(report.as_bytes()));
            }
            let written = if as_json {
                write_out(&output::json_text(&answer.json))
            } else {
                write_out(&answer.text)
            };
            match (written.and(delivery), answer.interrupted) {
                (Ok(()), true) => ExitCode::from(EXIT_INTERRUPTED),
                (Ok(()), false) => ExitCode::SUCCESS,
                (Err(code), _) => ExitCode::from(code),
            }
        }
        Err(error) => {
            report(&error, as_json, phase);
            ExitCode::from(error.exit_code())
        }
    }
}

/// Writes the result. A closed output, as when piped into `head`, is exit code 141, not a crash.
fn write_out(text: &str) -> Result<(), u8> {
    let mut out = io::stdout().lock();
    match out.write_all(text.as_bytes()).and_then(|()| out.flush()) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::BrokenPipe => Err(EXIT_OUTPUT_CLOSED),
        Err(error) => {
            let _ = writeln!(
                io::stderr(),
                "poet-proc: could not write the result: {error}"
            );
            Err(1)
        }
    }
}

/// One line on standard error: `poet-proc: <message>`, or a JSON object with the error's code.
fn report(error: &CliError, as_json: bool, phase: Phase) {
    let phase = match phase {
        Phase::Input => "input",
        Phase::Start => "start",
        Phase::Readiness => "readiness",
        Phase::Service => "service",
        Phase::Command => "command",
        Phase::Teardown => "teardown",
        Phase::Delivery => "delivery",
    };
    let line = if as_json {
        let mut body = serde_json::json!({"code":error.code(),"message":error.to_string(),"phase":phase,"reason":error.code()});
        if let CliError::NotReady { unready, limit } = error {
            let (reason, code) = match unready.reason {
                poet_proc::NotReady::TimedOut => ("timed_out", None),
                poet_proc::NotReady::Exited(Some(n)) => ("exited", Some(n)),
                poet_proc::NotReady::Exited(None) => ("signal", None),
            };
            body["reason"] = reason.into();
            body["exit_code"] = serde_json::json!(code);
            body["elapsed_ms"] = serde_json::json!(unready.elapsed.as_secs_f64() * 1000.);
            body["remaining_ms"] = serde_json::json!(
                limit.map(|d| d.saturating_sub(unready.elapsed).as_secs_f64() * 1000.)
            );
        }
        serde_json::json!({"error":body}).to_string()
    } else {
        format!("poet-proc: {error}")
    };
    let _ = writeln!(io::stderr(), "{line}");
}

/// Whether `--json` appears before `--` on the command line. Read from the arguments, not from
/// clap, so a usage error is reported as JSON even when clap cannot make sense of the rest.
fn wants_json(args: impl Iterator<Item = OsString>) -> bool {
    args.skip(1)
        .take_while(|arg| arg != "--")
        .any(|arg| arg == "--json")
}

/// Help and the version go to standard output with exit code 0. A usage error is reported like any
/// other error: one line, exit code 2.
fn parse_failure(error: clap::Error, as_json: bool) -> ExitCode {
    use clap::error::ErrorKind;
    match error.kind() {
        ErrorKind::DisplayHelp | ErrorKind::DisplayVersion => match write_out(&error.to_string()) {
            Ok(()) => ExitCode::SUCCESS,
            Err(code) => ExitCode::from(code),
        },
        kind => {
            let rendered = error.to_string();
            let first = rendered
                .lines()
                .next()
                .unwrap_or("")
                .trim_start_matches("error:")
                .trim();
            let message = if kind == ErrorKind::DisplayHelpOnMissingArgumentOrSubcommand
                || first.is_empty()
            {
                "a command is needed; see --help".to_string()
            } else {
                format!("{first}; see --help")
            };
            report(&CliError::Usage(message), as_json, Phase::Input);
            ExitCode::from(2)
        }
    }
}

/// A flag that Ctrl-C sets, so a wait ends and stops what it waits for.
fn interrupt_flag() -> Arc<AtomicBool> {
    let flag = Arc::new(AtomicBool::new(false));
    let set = flag.clone();
    if let Err(error) = ctrlc::set_handler(move || set.store(true, Ordering::SeqCst)) {
        let _ = writeln!(
            io::stderr(),
            "poet-proc: warning: Ctrl-C cannot be handled ({error}); an interrupt may leave the program running"
        );
    }
    flag
}

/// Reads the text of `--ready`.
fn probe(text: &str) -> Result<NetProbe, CliError> {
    NetProbe::parse(text).map_err(CliError::Probe)
}

/// Splits `with`'s arguments at the first `--`: the server, then the command.
fn split_at_separator(
    argv: Vec<OsString>,
    argc: Option<usize>,
) -> Result<(Vec<OsString>, Vec<OsString>), CliError> {
    let at = match argc {
        Some(i) if argv.get(i).is_some_and(|s| s == "--") => i,
        Some(_) => {
            return Err(CliError::Usage(
                "expected -- immediately after --server-argc tokens".into(),
            ))
        }
        None => argv.iter().position(|arg| arg == "--").ok_or_else(|| {
            CliError::Usage(
                "`with` needs a server, then --, then a command; see --help".to_string(),
            )
        })?,
    };
    let mut server = argv;
    let command = server.split_off(at + 1);
    server.pop();
    if server.first().is_none_or(|a| a.is_empty()) {
        return Err(CliError::Usage(
            "missing server before the second --".into(),
        ));
    }
    if command.first().is_none_or(|a| a.is_empty()) {
        return Err(CliError::Usage(
            "missing command after the second --".into(),
        ));
    }
    Ok((server, command))
}

/// Says on standard error that a service is ready. With --json too: it is progress, not a result.
fn say_ready(after: Duration) {
    let _ = writeln!(
        io::stderr(),
        "poet-proc: ready after {:.3} s",
        after.as_secs_f64()
    );
}

fn forward(bytes: &[u8]) -> Result<(), u8> {
    let mut err = io::stderr().lock();
    err.write_all(bytes)
        .and_then(|()| err.flush())
        .map_err(|e| {
            if e.kind() == io::ErrorKind::BrokenPipe {
                EXIT_OUTPUT_CLOSED
            } else {
                1
            }
        })
}

fn run(
    command: Command,
    as_json: bool,
    phase: &mut Phase,
    delivery: &mut Result<(), u8>,
) -> Result<output::Answer, CliError> {
    // Without --json a command's output is ours, as it is written. With --json it is kept and
    // copied to standard error, so standard output carries only the report.
    let command_stdout = if as_json {
        Stdout::Keep
    } else {
        Stdout::Inherit
    };
    match command {
        Command::Schema => {
            let document = schema::document();
            Ok(output::Answer {
                text: output::pretty_json_text(&document),
                report: None,
                json: document,
                interrupted: false,
            })
        }
        Command::Run {
            ready: None,
            timeout,
            argv,
        } => {
            let start = Start::from_argv(&argv)?.stdout(command_stdout);
            *phase = Phase::Command;
            let execution = System::new(interrupt_flag()).execute(&start, timeout)?;
            if as_json {
                *delivery = forward(&execution.stdout);
            }
            Ok(output::ran(&execution, timeout))
        }
        Command::Run {
            ready: Some(ready),
            timeout,
            argv,
        } => {
            let mut probe = probe(&ready)?;
            let start = Start::from_argv(&argv)?.stdout(command_stdout);
            let flag = interrupt_flag();
            let served = serve_traced(
                &System::new(flag.clone()),
                &start,
                Watch {
                    probe: &mut probe,
                    limit: timeout,
                    every: EVERY,
                    interrupted: &|| flag.load(Ordering::SeqCst),
                    on_ready: &mut say_ready,
                },
                phase,
            )?;
            output::served(served, timeout)
        }
        Command::With {
            ready,
            timeout,
            server_argc,
            argv,
        } => {
            let mut probe = probe(&ready)?;
            let (server, command) = split_at_separator(argv, server_argc)?;
            let server = Start::from_argv(&server)?.stderr(Stderr::Tail);
            let command = Start::from_argv(&command)?.stdout(command_stdout);
            let flag = interrupt_flag();
            let served = serve_while_traced(
                &System::new(flag.clone()),
                &server,
                &command,
                Watch {
                    probe: &mut probe,
                    limit: timeout,
                    every: EVERY,
                    interrupted: &|| flag.load(Ordering::SeqCst),
                    on_ready: &mut say_ready,
                },
                phase,
            )?;
            if as_json {
                if let poet_proc::ServedWhile::Ran { command, .. } = &served {
                    *delivery = forward(&command.stdout);
                }
            }
            output::served_while(served, timeout)
        }
    }
}

#[cfg(test)]
mod tests {
    use clap::CommandFactory;

    use super::*;

    /// Every command the start-here text shows parses: its command names and its flags exist.
    #[test]
    fn the_start_here_text_shows_real_commands() {
        let commands: Vec<&str> = START_HERE
            .lines()
            .filter(|line| line.trim_start().starts_with("poet-proc "))
            // A command ends where its explanation begins: after two spaces.
            .map(|line| line.trim_start().split("  ").next().unwrap())
            .collect();
        assert!(commands.len() >= 5, "{commands:?}");
        for command in commands {
            let parsed = Cli::command().try_get_matches_from(command.split_whitespace());
            assert!(parsed.is_ok(), "'{command}' does not parse: {parsed:?}");
        }
    }

    #[test]
    fn the_root_help_ends_with_the_start_here_text() {
        let help = Cli::command().render_long_help().to_string();
        assert!(help.contains("Start here:"), "{help}");
        assert!(help.trim_end().ends_with("every error code."), "{help}");
    }

    /// Every command and flag has help text.
    #[test]
    fn every_command_and_argument_has_help_text() {
        fn check(command: &clap::Command, path: &str) {
            assert!(
                command.get_about().is_some(),
                "command '{path}' has no help text"
            );
            for arg in command.get_arguments() {
                let id = arg.get_id().as_str();
                if id == "help" || id == "version" {
                    continue;
                }
                assert!(arg.get_help().is_some(), "'{path} {id}' has no help text");
            }
            for sub in command.get_subcommands() {
                check(sub, &format!("{path} {}", sub.get_name()));
            }
        }
        check(&Cli::command(), "poet-proc");
    }

    #[test]
    fn the_command_definition_is_valid() {
        Cli::command().debug_assert();
    }

    #[test]
    fn a_time_limit_is_a_whole_number_and_a_unit() {
        assert_eq!(parse_duration("500ms"), Ok(Duration::from_millis(500)));
        assert_eq!(parse_duration("2s"), Ok(Duration::from_secs(2)));
        assert_eq!(parse_duration("10m"), Ok(Duration::from_secs(600)));
        assert_eq!(parse_duration("1h"), Ok(Duration::from_secs(3600)));
        for unit in ["m", "h"] {
            let scale = if unit == "m" { 60 } else { 3600 };
            let overflow = u64::MAX / scale + 1;
            assert!(parse_duration(&format!("{overflow}{unit}")).is_err());
        }
        let largest = Duration::from_secs(u64::MAX);
        assert_eq!(
            parse_duration(&format!("{}s", u64::MAX)).is_ok(),
            std::time::Instant::now().checked_add(largest).is_some()
        );
        for wrong in ["10", "m", "1.5s", "10d", "0s", "-1s", ""] {
            assert!(parse_duration(wrong).is_err(), "{wrong}");
        }
    }

    #[test]
    fn json_is_wanted_only_before_the_programs_arguments() {
        let args = |items: &[&str]| items.iter().map(OsString::from).collect::<Vec<_>>();
        assert!(wants_json(
            args(&["poet-proc", "--json", "run", "--", "x"]).into_iter()
        ));
        assert!(!wants_json(
            args(&["poet-proc", "run", "--", "x", "--json"]).into_iter()
        ));
    }

    #[test]
    fn with_splits_its_arguments_at_the_first_separator() {
        let args = |items: &[&str]| items.iter().map(OsString::from).collect::<Vec<_>>();
        let (server, command) =
            split_at_separator(args(&["s", "-x", "--", "c", "--", "y"]), None).unwrap();
        let (literal, child) = split_at_separator(
            args(&["s", "--", "two words", "--", "é", "--json", "--"]),
            Some(3),
        )
        .unwrap();
        assert_eq!(literal, args(&["s", "--", "two words"]));
        assert_eq!(child, args(&["é", "--json", "--"]));
        assert_eq!(server, args(&["s", "-x"]));
        assert_eq!(command, args(&["c", "--", "y"]));
        for wrong in [&["s"][..], &["--", "c"], &["s", "--"]] {
            assert!(
                matches!(
                    split_at_separator(args(wrong), None),
                    Err(CliError::Usage(_))
                ),
                "{wrong:?}"
            );
        }
    }
}
