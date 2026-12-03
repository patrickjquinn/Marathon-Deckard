use std::env;
use std::path::Path;
use std::process::Command;

use deckard_host_tools::names;
use deckard_launch::Result;
use deckard_launch::session::NativeBackend;

const USAGE: &str = "usage: deckard-launch app launch PACKAGE | app intent ACTION URI | prop get KEY | prop set KEY VALUE";

/// Set in the launch run again after Android restarted under the first.
const RETRIED: &str = "DECKARD_LAUNCH_RETRIED";

fn run(backend: &mut NativeBackend, args: &[String]) -> Result<()> {
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    match args.as_slice() {
        ["app", "launch", package] => backend.launch_app(package),
        ["app", "intent", action, uri] => backend.launch_intent(action, uri),
        ["prop", "get", key] => {
            let value = backend.get_property(key)?;
            if !value.is_empty() {
                println!("{value}");
            }
            Ok(())
        }
        ["prop", "set", key, value] => backend.set_property(key, value),
        _ => Err(USAGE.into()),
    }
}

fn backend() -> Result<NativeBackend> {
    let config = env::var("DECKARD_CONFIG").unwrap_or_else(|_| names::CONFIG.into());
    let session_unit =
        env::var("DECKARD_SESSION_UNIT").unwrap_or_else(|_| "deckard-session.service".into());
    NativeBackend::new(Path::new(&config), &session_unit)
}

/// The same launch in a new process, whose Binder connection is to the
/// Android that runs now.
fn run_again() -> Result<i32> {
    let status = Command::new(env::current_exe()?)
        .args(env::args_os().skip(1))
        .env(RETRIED, "1")
        .status()?;
    Ok(status.code().unwrap_or(1))
}

fn main() {
    let args: Vec<String> = env::args().skip(1).collect();
    let mut backend = match backend() {
        Ok(backend) => backend,
        Err(err) => {
            eprintln!("deckard-launch: {err}");
            std::process::exit(1);
        }
    };
    let Err(err) = run(&mut backend, &args) else {
        return;
    };
    // A boot that hung was restarted under this launch: launching into the
    // new Android, not failing, is what the person asked for.
    let launch = args.first().is_some_and(|a| a == "app");
    if launch && env::var_os(RETRIED).is_none() && backend.session_restarted() {
        eprintln!("deckard-launch: Android restarted while starting ({err}); launching again");
        match run_again() {
            Ok(code) => std::process::exit(code),
            Err(again) => eprintln!("deckard-launch: {again}"),
        }
    }
    eprintln!("deckard-launch: {err}");
    std::process::exit(1);
}
