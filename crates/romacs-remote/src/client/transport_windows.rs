//! No transport: on Windows every connection is refused, here.
//!
//! [`super::transport`] is the one way the client reaches a host, and this
//! file is all of it on Windows. The build holds no code that starts `ssh`
//! or a container's client, opens a socket, or reads or writes an access
//! token. Before any of that may come, starting and stopping those programs,
//! quitting while one connects, and who may read the stored tokens have to
//! be settled for Windows.
use std::sync::Arc;
use std::time::Duration;

use romacs_remote_proto::msg::{ErrorCode, RpcError};
use romacs_remote_proto::path::RemotePath;

use super::conn::{EventSink, RemoteConn};

/// What every attempt to reach a remote host is answered with.
#[must_use]
pub fn unavailable() -> RpcError {
    RpcError::new(ErrorCode::Unsupported, "Remote connections are not available on Windows yet")
}

/// Refuse to open a connection for REMOTE, after the one check that needs no
/// connection.
pub fn connect_remote(
    remote: &RemotePath,
    _cache_ttl: Duration,
    _event_sink: EventSink,
) -> Result<Arc<RemoteConn>, RpcError> {
    remote.target().ok_or_else(|| RpcError::new(ErrorCode::InvalidInput, "empty remote hops"))?;
    Err(unavailable())
}

#[cfg(test)]
mod tests {
    use super::unavailable;
    use crate::client::RemoteManager;
    use romacs_remote_proto::msg::RpcError;
    use romacs_remote_proto::path::{RemotePath, parse_remote_path};

    fn refused<T>(result: Result<T, RpcError>) -> bool {
        result.is_err_and(|error| error.code == unavailable().code && error.message == unavailable().message)
    }

    fn named(name: &str) -> RemotePath {
        parse_remote_path(name).unwrap_or_else(|| panic!("{name} names no remote file"))
    }

    /// Every method a name can ask for, whatever it would start or dial.
    #[test]
    fn no_method_connects() {
        let manager = RemoteManager::default();
        for name in ["/ssh:me@host:/f", "/ssh:a|ssh:b:/f", "/ssh:host#2222:/f", "/docker:box:/f", "/podman:box:/f", "/tailscale:host:/f", "/mock:local:/f"] {
            let remote = named(name);
            assert!(refused(manager.get_or_connect(&remote)), "{name}");
            assert!(!manager.is_connected(&remote), "{name}");
        }
        assert!(manager.summaries().is_empty());
        assert_eq!(manager.disconnect_all(), 0);
    }

    /// The operations Lisp reaches, each of which would connect first.
    #[test]
    fn no_operation_connects() {
        let (manager, remote) = (RemoteManager::default(), named("/ssh:me@host:/f"));
        assert!(refused(manager.stat(&remote, true)));
        assert!(refused(manager.truename(&remote)));
        assert!(refused(manager.read_dir(&remote, true)));
        assert!(refused(manager.remote_home(&remote)));
        assert!(refused(manager.read_link(&remote)));
        assert!(refused(manager.mkdir(&remote, true, None)));
        assert!(refused(manager.remove(&remote, false, false)));
        assert!(refused(manager.statvfs(&remote)));
        assert!(refused(manager.system_processes(&remote)));
        assert!(refused(manager.exec_sync(&remote, "true".into(), vec![], vec![], None, true, true, || false)));
        assert!(refused(manager.ping_us(&remote)));
        assert!(manager.drain_watch_events().is_empty());
    }
}
