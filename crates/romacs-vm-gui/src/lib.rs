//! The editor's library: its Lisp setup, command loop glue, fonts and terminal
//! service, which the program and the integration tests share. The process
//! itself (the event loop, the paint path, worlds, the client) is `main.rs`'s.
pub mod bundled_fonts;
pub mod command;
pub mod echo;
pub mod eval_last_sexp;
pub mod fonts;
pub mod grammars;
pub mod host_wait;
pub mod lisp_layout;
pub mod loading;
pub mod loadup;
pub mod measure;
pub mod native;
// The browser helper (CEF) and the terminal helper (a PTY) run over Unix
// sockets and descriptors. Neither is available on Windows yet:
// a Windows session attaches no browser or terminal host, so their primitives
// refuse ("No terminal host attached"), and nothing pretends to run them.
#[cfg(unix)]
mod browser_link;
#[cfg(unix)]
mod browser_log;
#[cfg(unix)]
mod browser_mirror;
#[cfg(unix)]
mod browser_mouse;
#[cfg(unix)]
mod browser_prompts;
#[cfg(unix)]
pub mod browser_service;
#[cfg(unix)]
mod browser_start;
pub mod presentation;
pub mod quit;
pub mod startup;
pub mod stderr;
#[cfg(unix)]
pub mod terminal;
pub mod turn_waits;
pub mod live_image;
pub mod watchdog;
#[cfg(test)]
#[path = "../tests/support/home.rs"]
mod test_home;

/// The arena as this library's unit tests' allocator, so a test's loadup
/// can restore a world (`test_world`), as the program's does.
#[cfg(test)]
#[global_allocator]
static ALLOCATOR: romacs_vm::world::arena::Arena = romacs_vm::world::arena::Arena;
#[cfg(test)]
mod test_world;

#[cfg(test)]
#[path = "../tests/support/evaluator.rs"]
mod evaluator;
