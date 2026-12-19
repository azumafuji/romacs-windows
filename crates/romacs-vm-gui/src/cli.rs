//! Process switches in order. A tool consumes the remainder of the command
//! line as soon as its switch is seen, before any session worker starts.
use super::{batch, exit, services, spawn_evaluator, startup, use_collector_threads, world};
use romacs_vm::Vm;
use std::path::PathBuf;

mod batch_line;

/// `--help`.
const USAGE: &str = "\
Usage: romacs [OPTION...] [[+LINE[:COLUMN]] FILE]...

  FILE                  Visit FILE
  +LINE[:COLUMN] FILE   Go to LINE and optional COLUMN (both start at 1)
  -q, --no-init-file    Skip your init file
  -Q, --quick           Also skip site Lisp and Romacs defaults
  -l, --load FILE       Load a Lisp file
  -f, --funcall FUNC    Call a Lisp function
  --eval EXPR           Evaluate a Lisp expression
  --batch               Run without a window and exit
  --server NAME         Start or reuse a named session
  -n, --no-wait         With --server, return without waiting for C-x #
  --version             Show the Romacs version
  --help                Show this help
  --help-all            Also show startup and diagnostic options

Examples:
  romacs +42 notes.org
  romacs -q +42:10 main.rs
  romacs --batch --eval '(princ (+ 2 2))'
";

const ADVANCED: &str = "
Startup and diagnostics:
  --loadup              run GNU's loadup chain; a live launch boots from its world
  --gnu-lisp            load GNU Lisp alone
  --no-gnu-lisp         start the workspace without GNU Lisp
  --world-store DIR     keep worlds in DIR (default $XDG_CACHE_HOME/romacs/worlds)
  --world-build         prepare the live and batch worlds without opening
                        a window, then exit. Before --batch, prepare only
                        the batch world in the selected store.
  --world-census        print what the base world of a live --loadup launch
                        holds, kind by kind (JSON), reading the store only
  --world-reset         forget the store's failed builds and what builds could
                        not capture, so the next launch builds again
  --world-reset=all     remove the store's worlds and files altogether
  --geometry WxH        the window's size
  --restore IMAGE       restore the session image IMAGE after the init
  --compile-lisp FILE   compile FILE into the compiled-Lisp store (what a
                        compiled load runs on a miss)
  --compile-lisp-tree [--jobs N]  compile the installation's Lisp into its
                        compiled-Lisp store ahead of use, N at a time (default 4)
  ROMACS_WORLD=off      boot from source, without a world
  ROMACS_COMPILED_LISP=on|off  load GNU-compiled-kind files through compiled
                        artifacts (default: on in a live session, off in --batch)
  ROMACS_DIAGNOSTICS=1  print each paint, message, the render thread's frame counters
                        and the loadup tables on stderr (harnesses)
  ROMACS_SNAPSHOT_DUMP=FILE  append each frame redisplay publishes to FILE, one
                        line, face handles resolved (harnesses comparing builds)
  ROMACS_RENDER_STALL_MS=N  call a paint the window has not drawn in N ms
                        stalled (default 2000): editing goes on, once told
";

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(super) enum Init {
    #[default]
    User,
    Skip,
    Quick,
}

#[derive(Default)]
pub(super) struct Server {
    pub name: Option<String>,
    /// A client asked for a window while the world restores.
    pub frame: bool,
    /// The client has nothing to visit. Its first paint is the landing.
    pub landing: bool,
}

pub(super) struct Session {
    pub launch: startup::Launch,
    pub init: Init,
    pub server: Server,
    pub socket: Option<String>,
    pub geometry: Option<(u32, u32)>,
    pub live: bool,
    pub g1: bool,
    pub force_gc: bool,
    pub floor: Option<usize>,
}

impl Default for Session {
    fn default() -> Self {
        // Standalone launches keep the workspace default. Loading loadup.el
        // unconditionally raised median launch-to-ready from 0.13s to 0.95s.
        Self {
            launch: startup::Launch::Workspace, init: Init::User, server: Server::default(),
            socket: None, geometry: None, live: true, g1: false, force_gc: false, floor: None,
        }
    }
}

#[derive(Default)]
pub(super) struct Worlds {
    store: Option<PathBuf>,
    build: bool,
    census: bool,
    reset: Option<bool>,
}

impl Worlds {
    fn reset(self, everything: bool) -> Result<(), String> {
        let store = self.store.or_else(default_store).ok_or("no world store to reset")?;
        let removed = world::reset_store(&store, everything)?;
        romacs_vm::host::event_line("romacs-world", &serde_json::json!({
            "event": "reset", "store": store, "everything": everything, "removed": removed
        }));
        Ok(())
    }

    /// A GNU batch invocation, with its actions in command-line order.
    /// Preparing the world may fork and takes no other argument. Only
    /// ordinary batch evaluation can start collector threads here.
    fn batch(self, quick: bool, actions: Vec<String>) -> Result<(), String> {
        if self.build {
            if !actions.is_empty() { return Err("--world-build --batch takes no other arguments".into()); }
            #[cfg(unix)]
            return batch::prepare(build_store(self.store)?);
            #[cfg(windows)]
            return Err("--world-build: not available on Windows yet".into());
        }
        use_collector_threads();
        let (quick, args) = batch_line::order(actions, quick)?;
        batch::run_emacs(args, quick, self.store)
    }

    /// The named store wins. Otherwise try the installation before the user.
    fn show_census(&self) -> Result<(), String> {
        let user = || default_store().ok_or_else(|| "no world store".to_owned())
            .and_then(|store| world::census(&store));
        let census = match &self.store {
            Some(store) => world::census(store),
            None => world::installed_store().map(|store| world::census(&store)).filter(Result::is_ok).unwrap_or_else(user),
        };
        println!("{}", census?);
        Ok(())
    }

    /// Census and build use the session's collector and tracing but no window.
    pub(super) fn prepare(self, session: &Session) -> Result<Option<Store>, String> {
        let loadup = session.live && session.launch == startup::Launch::Loadup;
        if self.census {
            if !loadup { return Err("--world-census needs a live --loadup launch".into()); }
            self.show_census()?;
            return Ok(None);
        }
        if self.build {
            if !loadup { return Err("--world-build needs a live --loadup launch".into()); }
            let store = build_store(self.store)?;
            #[cfg(unix)]
            {
                world::prepare(&world::open(store.clone())?)?;
                batch::prepare_beside(store);
            }
            #[cfg(windows)]
            world::prepare(&world::open(store)?)?;
            return Ok(None);
        }
        let named = self.store;
        let path = match (loadup, world::store_disabled()) {
            (true, false) => named.clone().or_else(default_store),
            (true, true) => {
                romacs_vm::host::event_line("romacs-world", &serde_json::json!({"mode": "source", "reason": world::SOURCE_REASON}));
                None
            }
            (false, _) => None,
        };
        // A builder runs before any window. A launch opens the same store
        // later on the evaluator while the display starts on this thread.
        if let Some(store) = path.as_ref().filter(|_| world::store_building()) {
            world::build_here(&world::open(store.clone())?)?;
        }
        if loadup && !world::store_building() {
            batch::configure_compiled_lisp(named.as_deref(), true, None);
        }
        Ok(Some(Store { path, try_installed: named.is_none() }))
    }
}

pub(super) struct Store {
    pub path: Option<PathBuf>,
    pub try_installed: bool,
}

fn default_store() -> Option<PathBuf> {
    world::default_store(|name| std::env::var_os(name))
}

fn build_store(store: Option<PathBuf>) -> Result<PathBuf, String> {
    if world::store_disabled() { return Err("--world-build with ROMACS_WORLD=off".into()); }
    store.or_else(default_store).ok_or_else(|| "no world store".to_owned())
}

#[derive(Default)]
pub(super) struct Options {
    pub session: Session,
    pub worlds: Worlds,
    pub trace_latency: bool,
    pub trace_scene: bool,
}

pub(super) enum Command {
    Session(Options),
    Finished(Option<exit::Exit>),
}

type Args = std::vec::IntoIter<String>;

pub(super) fn parse(arguments: Vec<String>) -> Result<Command, String> {
    let mut options = Options::default();
    // Files and actions wait for the session, or for a later `--batch`.
    let mut actions = Vec::new();
    let mut batch = None;
    let mut remaining = arguments.into_iter();
    while let Some(arg) = remaining.next() {
        let end = match arg.as_str() {
            "--help" => { print!("{USAGE}"); None }
            "--help-all" => { print!("{USAGE}{ADVANCED}"); None }
            "--version" => { println!("Romacs {}", env!("CARGO_PKG_VERSION")); None }
            "--batch" | "-batch" => {
                if batch.is_none() && !options.worlds.build && actions.is_empty() && batch::own(remaining.as_slice()) {
                    use_collector_threads();
                    batch::run_forms(remaining.as_slice())?;
                    return Ok(Command::Finished(None));
                }
                // GNU removes exact duplicates. A different spelling reaches
                // command-line-1 as an unknown switch, before any action runs.
                if batch.get_or_insert_with(|| arg.clone()) != &arg { actions.insert(0, arg); }
                continue;
            }
            _ if batch.is_some() => { batch_line::take_action(&mut actions, arg, &mut remaining); continue; }
            "--loadup-report" => { loadup_report(remaining.collect())?; None }
            "--compile-lisp-tree" => {
                let jobs = compile_jobs(remaining)?;
                #[cfg(unix)]
                { batch::compile_lisp_tree(jobs)?; None }
                #[cfg(windows)]
                { let _ = jobs; return Err("--compile-lisp-tree: not available on Windows yet".into()); }
            }
            "--compile-lisp" => {
                let file = remaining.next().ok_or("--compile-lisp needs a FILE")?;
                #[cfg(unix)]
                { batch::compile_lisp(file.into(), options.worlds.store)?; None }
                #[cfg(windows)]
                { let _ = file; return Err("--compile-lisp: not available on Windows yet".into()); }
            }
            // A session checks these before restarting into this build.
            "--terminal-versions" | "--terminal-helper" | "--isolate" => services::helper(arg, remaining),
            _ => {
                if !options.apply(&arg, &mut remaining)? { batch_line::take_action(&mut actions, arg, &mut remaining); }
                continue;
            }
        };
        return Ok(Command::Finished(end));
    }
    dispatch(options, actions, batch.is_some())
}

fn compile_jobs(mut remaining: Args) -> Result<usize, String> {
    match (remaining.next().as_deref(), remaining.next()) {
        (None, _) => Ok(4),
        (Some("--jobs"), Some(n)) => n.parse::<usize>().map_err(|e| format!("--jobs: {e}")),
        _ => Err("usage: --compile-lisp-tree [--jobs N]".into()),
    }
}

fn dispatch(options: Options, actions: Vec<String>, batch: bool) -> Result<Command, String> {
    if batch {
        options.worlds.batch(options.session.init == Init::Quick, actions)?;
        return Ok(Command::Finished(None));
    }
    let mut actions = actions.into_iter();
    while let Some(arg) = actions.next() { visit(&arg, &mut actions)?; }
    if let Some(everything) = options.worlds.reset {
        options.worlds.reset(everything)?;
        return Ok(Command::Finished(None));
    }
    Ok(Command::Session(options))
}

impl Options {
    /// Take ARG when it is a session option, with its value from REMAINING.
    fn apply(&mut self, arg: &str, remaining: &mut Args) -> Result<bool, String> {
        let session = &mut self.session;
        match arg {
            "--world-build" => self.worlds.build = true,
            "--world-census" => self.worlds.census = true,
            "--world-store" => self.worlds.store = Some(std::path::absolute(remaining.next().ok_or("missing world store")?).map_err(|e| e.to_string())?),
            "--world-reset" => self.worlds.reset = Some(false),
            "--world-reset=all" => self.worlds.reset = Some(true),
            #[cfg(unix)]
            "--serve" => {
                let name = crate::client::server_name(&remaining.next().ok_or("--serve needs a NAME")?)?;
                romacs_vm::host::set_daemon(&name);
                session.server.name = Some(name);
            }
            #[cfg(windows)]
            "--serve" => return Err("--serve: not available on Windows yet".into()),
            "--serve-frame" => session.server.frame = true,
            "--serve-landing" => session.server.landing = true,
            "--wayland" => { session.socket = Some(remaining.next().ok_or("missing socket")?); session.live = false; }
            "--geometry" => session.geometry = Some(parse_geometry(&remaining.next().ok_or("missing geometry WIDTHxHEIGHT")?)?),
            "--live" => session.live = true,
            "-Q" | "-quick" | "--quick" => session.init = Init::Quick,
            "--no-init" | "-q" | "-no-init-file" | "--no-init-file" => {
                if session.init == Init::User { session.init = Init::Skip; }
            }
            "--trace-latency" => self.trace_latency = true,
            "--trace-scene" => self.trace_scene = true,
            "--gc-floor" => {
                let value = remaining.next().ok_or("missing GC floor")?;
                session.floor = Some(value.parse::<usize>().map_err(|e| e.to_string())?);
            }
            "--gc-between-snapshot-and-paint" => session.force_gc = true,
            "--g1" => session.g1 = true,
            "--gnu-lisp" => session.launch = startup::Launch::GnuOnly,
            "--loadup" => session.launch = startup::Launch::Loadup,
            "--no-gnu-lisp" => session.launch = startup::Launch::Workspace,
            _ => return Ok(false),
        }
        Ok(true)
    }
}

fn visit(arg: &str, remaining: &mut Args) -> Result<(), String> {
    if arg == "--" {
        startup::visit_at_startup(arg);
        for file in remaining { startup::visit_at_startup(&file); }
    } else if startup::StartupOption::parse(arg).is_some() {
        startup::visit_at_startup(arg);
        startup::visit_at_startup(&remaining.next().ok_or_else(|| format!("{arg} needs an argument"))?);
    } else if let Some((option, value)) = arg.split_once('=')
        && option.starts_with("--") && startup::StartupOption::parse(option).is_some()
    {
        startup::visit_at_startup(option);
        startup::visit_at_startup(value);
    } else if arg.starts_with('-') {
        return Err(format!("unknown option {arg}"));
    } else {
        startup::visit_at_startup(arg);
    }
    Ok(())
}

fn parse_geometry(value: &str) -> Result<(u32, u32), String> {
    let (w, h) = value.split_once('x').ok_or("geometry must be WIDTHxHEIGHT")?;
    let w = w.parse::<u32>().map_err(|e| e.to_string())?;
    let h = h.parse::<u32>().map_err(|e| e.to_string())?;
    if !(320..=16384).contains(&w) || !(200..=16384).contains(&h) { return Err("geometry out of range".into()); }
    Ok((w, h))
}

/// `--loadup-report [EXPR...]`: run `--loadup`'s GNU Lisp chain exactly as
/// the GUI's startup does, on the same 64 MiB evaluator, with no window; print
/// the per-site table, then each EXPR evaluated in that VM and its printed value.
fn loadup_report(exprs: Vec<String>) -> Result<(), String> {
    spawn_evaluator(move || -> Result<(), String> {
        let mut vm = Vm::new();
        let report = startup::drive_loadup(&mut vm, &startup::lisp_dir())?;
        print!("{}", report.table());
        eprintln!("romacs: {} ({:.1}s); GNU's dump would stop at {}", report.status(), report.seconds,
                  report.gnu_would_stop().unwrap_or_else(|| "nothing".into()));
        for expr in exprs {
            let printed = vm.eval_source(&expr).and_then(romacs_vm::Local::display);
            println!("eval\t{expr}\t{}", match printed { Ok(p) => p, Err(e) => format!("ERROR {e}") });
        }
        Ok(())
    })?.join().map_err(|_| "evaluator panicked".to_owned())?
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn skipping_the_user_init_keeps_site_lisp_unless_quick() {
        for arg in ["-q", "-no-init-file", "--no-init-file", "--no-init", "-Q", "-quick", "--quick"] {
            let Command::Session(options) = parse(vec![arg.to_owned()]).unwrap() else { panic!("expected a session") };
            let quick = matches!(arg, "-Q" | "-quick" | "--quick");
            assert!(options.session.init == if quick { Init::Quick } else { Init::Skip }, "{arg}");
        }
    }

    #[test]
    fn quick_launch_survives_no_init_and_live_keeps_the_named_socket() {
        let args = ["-Q", "--no-init", "--wayland", "probe", "--live", "--gnu-lisp", "--loadup", "--geometry", "900x640"];
        let Command::Session(options) = parse(args.map(str::to_owned).into()).unwrap() else { panic!("expected a session") };
        assert!(options.session.init == Init::Quick);
        assert!(options.session.live);
        assert_eq!(options.session.socket.as_deref(), Some("probe"));
        assert_eq!(options.session.launch, startup::Launch::Loadup);
        assert_eq!(options.session.geometry, Some((900, 640)));
    }

    #[test]
    fn required_arguments_are_checked_before_starting_a_session() {
        for (args, reason) in [
            (vec!["--geometry"], "missing geometry WIDTHxHEIGHT"),
            (vec!["--geometry", "319x800"], "geometry out of range"),
            (vec!["--world-store"], "missing world store"),
            (vec!["--wayland"], "missing socket"),
            (vec!["--compile-lisp"], "--compile-lisp needs a FILE"),
            (vec!["--compile-lisp-tree", "--jobs"], "usage: --compile-lisp-tree [--jobs N]"),
        ] {
            let error = parse(args.into_iter().map(str::to_owned).collect()).err().unwrap();
            assert_eq!(error, reason);
        }
    }

    /// An operand that reads as `--batch` is the operand: no batch session
    /// starts, and the session reports the option it does not know.
    #[test]
    fn batch_as_an_operand_starts_no_batch_session() {
        for (args, reason) in [(vec!["-L", "--batch"], "unknown option -L"), (vec!["--bogus", "-Q"], "unknown option --bogus")] {
            assert_eq!(parse(args.into_iter().map(str::to_owned).collect()).err().as_deref(), Some(reason));
        }
    }
}
