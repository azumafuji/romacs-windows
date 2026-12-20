//! Shared local stream socket (`AF_UNIX`) layer for `romacs-mcp` and
//! `romacs-agent-host`.
#![cfg_attr(windows, deny(unsafe_code))]
#![cfg_attr(not(windows), forbid(unsafe_code))]

pub mod local_socket;
