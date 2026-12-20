//! Windows's processes in host terms: what `subprocess/windows.rs` and
//! `prim/leaf/process/make_windows.rs` fill Romacs's per-system process
//! functions with. Each part answers to a Linux one:
//!
//! | Here | Linux |
//! |---|---|
//! | `registry`: sources by key, their levels, waits on them | the descriptor table and poll(2) |
//! | `pipe`: a child's standard stream | pipe(2) |
//! | `spawn`: `CreateProcessW`, only the named handles inherited | `posix_spawn` with the descriptors placed |
//! | `job`: one job a child | the process group of `setsid` |
//! | `children`: each child's process handle and job until it is reaped | the kernel's unreaped child, pinning its pid |
//!
//! None of it runs Lisp or holds a Lisp value.
mod children;
mod job;
mod pipe;
mod quote;
mod registry;
mod socket;
mod spawn;

pub(crate) use children::{TERMINATED, ended, exited_now, forget, interrupt, let_go, terminate, wait, watch};
pub(crate) use pipe::{child_input, pipe};
pub(crate) use registry::{abort, add_null, add_reader, add_wake, add_writer, close, poll, read, wake, write};
pub(crate) use socket::{
    LOCAL_SOCKET_PATH_MAX, accept_socket, add_tcp_listener, add_tcp_stream, connect_inet_nonblocking,
    connect_local, connect_local_nonblocking, dup_socket, listen_local, shutdown_write,
    socket_address, socket_error, strip_extended,
};
pub(crate) use spawn::{Spawn, spawn};
