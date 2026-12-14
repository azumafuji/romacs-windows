//! What makes this process something other than an editor session, and the
//! services a live session attaches. The server's client, the restart
//! supervisor, a terminal's helper and a worker isolate run over Unix
//! sockets, descriptor passing and exec, and so do the browser and terminal
//! hosts. None is available on Windows yet: there their
//! options refuse, and a session attaches no such host, so their primitives
//! refuse; nothing pretends to run them.
use romacs_display_runtime::paint_host::PaintSender;
use romacs_vm::Vm;
use std::sync::Arc;

/// Run the process ARGV names when it is not a session: the server's client,
/// or the restart supervisor, each exiting with its status. Else catch the
/// user signals a session takes.
#[cfg(unix)]
pub fn before_session(argv: &[String]) -> Result<(), String> {
    if crate::client::selected(argv) { std::process::exit(crate::client::main(argv)); }
    if argv.first().map(String::as_str) == Some("--server-exited") { std::process::exit(crate::client::exited(argv)); }
    if argv.first().map(String::as_str) == Some("--restart-supervise") { std::process::exit(crate::restart::supervise(argv)); }
    romacs_vm::host::catch_user_signals().map_err(|e| format!("user signals: {e}"))
}

/// Windows: refuse the first option of ARGV, before any `--`, that names a
/// service not available there yet: the server and its client, session
/// restart, the terminal helper, worker isolates, and world images with the
/// compiled Lisp they key (`world::World`). No user signal (SIGUSR1,
/// SIGUSR2) is caught.
#[cfg(windows)]
pub fn before_session(argv: &[String]) -> Result<(), String> {
    argv.iter().take_while(|arg| *arg != "--").find_map(|option| refusal(option)).map_or(Ok(()), Err)
}

/// Why OPTION is refused on Windows, when it names a service not available
/// there yet ([`before_session`]).
#[cfg(windows)]
fn refusal(option: &str) -> Option<String> {
    let name = option.split_once('=').map_or(option, |(name, _)| name);
    matches!(name, "--server" | "--server-exited" | "--serve" | "--restart-supervise" | "--isolate"
                   | "--terminal-versions" | "--terminal-helper" | "--world-build" | "--world-census"
                   | "--world-reset" | "--world-store" | "--compile-lisp" | "--compile-lisp-tree")
        .then(|| format!("{name}: not available on Windows yet"))
}

/// This process as the helper OPTION names, given the rest of the command
/// line, ARGS; its end, when it has one to report: `--terminal-versions`
/// prints the versions of terminal helper this build's sessions read (what a
/// session about to restart into this build asks first); `--terminal-helper`
/// is a terminal's helper (terminal/helper.rs: no VM, no display);
/// `--isolate` a worker isolate, whose own end is its spawner's to report and
/// whose failure says why here.
#[cfg(unix)]
pub fn helper(option: String, mut args: std::vec::IntoIter<String>) -> Option<crate::exit::Exit> {
    match option.as_str() {
        "--terminal-versions" => {
            let versions = romacs_vm_gui::terminal::proto::VERSIONS;
            println!("{} {}", versions.start(), versions.end());
            None
        }
        "--terminal-helper" => romacs_vm_gui::terminal::helper::run(&args.next().unwrap_or_default()).err()
                                   .map(|error| crate::exit::Exit::new("terminal-helper-error", error, 1)),
        _ => crate::isolate_worker::run(std::iter::once(option).chain(args).collect()).err()
                .map(|error| crate::exit::Exit::new("isolate-error", error, 1)),
    }
}

/// Windows: `before_session` refuses these options first; were one to come
/// here, its end says it is not available rather than run anything.
#[cfg(windows)]
#[expect(clippy::needless_pass_by_value, clippy::unnecessary_wraps, reason = "the Unix helper's signature; before_session refuses these options first")]
pub fn helper(option: String, _args: std::vec::IntoIter<String>) -> Option<crate::exit::Exit> {
    Some(crate::exit::Exit::new("unavailable", format!("{option}: not available on Windows yet"), 1))
}

/// Attach a live session's services to VM: the termination signals, which
/// call WAKE, and the browser and terminal hosts, the browser painting
/// through SENDER. On Windows none is attached yet: the window's own close
/// reaches the session through the display, and the hosts' primitives refuse.
#[cfg_attr(windows, expect(clippy::unnecessary_wraps, reason = "Unix attaches hosts that can fail to; Windows attaches none yet"))]
pub fn attach_hosts(vm: &mut Vm, sender: &Arc<PaintSender>, wake: Arc<dyn Fn() + Send + Sync>) -> Result<(), String> {
    #[cfg(unix)]
    {
        romacs_vm::host::catch_termination_signals(wake.clone()).map_err(|e| e.to_string())?;
        vm.set_browser_host(Some(Box::new(romacs_vm_gui::browser_service::Service::new(wake.clone()).with_frames(sender.clone()))));
        vm.set_terminal_host(Some(Box::new(romacs_vm_gui::terminal::service::Service::with_wake(wake))))?;
    }
    #[cfg(windows)]
    let _ = (vm, sender, wake);
    Ok(())
}
