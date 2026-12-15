//! Frames over a real worker socket.
use super::peer::{FLAG_SEALED, PACKET, Received, Report};
use super::*;
use crate::frozen::INLINE_LIMIT;

fn packet(kind: Kind, generation: u64, flags: u8, body: &[u8]) -> Vec<u8> {
    let mut packet = vec![kind as u8];
    packet.extend_from_slice(&generation.to_le_bytes());
    packet.push(flags);
    packet.extend_from_slice(body);
    packet
}

fn assert_refused(peer: &mut Peer, sender: &OwnedFd, packet: &[u8], fd: Option<BorrowedFd<'_>>, reason: &str) {
    crate::host::send_packet(sender.as_fd(), packet, fd).unwrap();
    let error = peer.receive(&mut |_| panic!("unexpected process report"))
        .err().unwrap_or_else(|| panic!("accepted {reason}"));
    assert_eq!(error.kind(), std::io::ErrorKind::InvalidData);
    assert!(error.to_string().contains(reason), "{error}");
    assert!(peer.inbox.is_empty());
}

#[test]
fn malformed_reports_fail_at_the_first_invalid_field() {
    let (receiver, sender) = crate::host::socketpair().unwrap();
    let mut peer = Peer::new(receiver);
    for (bytes, reason) in [
        (vec![0xff; 9], "short isolate frame"),
        (packet(Kind::Died, u64::MAX, 0, &[]), "unknown isolate frame"),
        (packet(Kind::Fork, u64::MAX, 0, &[]), "generation"),
        (packet(Kind::Fork, 1, 0, &[]), "fork frame without a socket"),
        (packet(Kind::Reaped, 0, 0, &[0; 7]), "short report frame"),
    ] {
        assert_refused(&mut peer, &sender, &bytes, None, reason);
    }
}

#[test]
fn wire_generations_must_fit_a_nonnegative_fixnum() {
    let (receiver, sender) = crate::host::socketpair().unwrap();
    let mut vm = Vm::new();
    vm.isolates.parent = Some(Peer::new(receiver));
    let frozen = vm.encode_frozen(Value::TRUE).unwrap_or_else(|_| panic!("t must freeze"));
    let max = Value::MAX_FIXNUM as u64;
    for (kind, body) in [(Kind::Text, b"payload".as_slice()), (Kind::Message, frozen.as_slice())] {
        let peer = vm.isolates.parent.as_mut().unwrap();
        for generation in [max + 1, u64::MAX] {
            assert_refused(peer, &sender, &packet(kind, generation, 0, body), None, "generation");
        }
        crate::host::send_packet(sender.as_fd(), &packet(kind, max, 0, body), None).unwrap();
        assert!(matches!(peer.receive(&mut |_| unreachable!()).unwrap(), Received::Frame));
        let value = vm.isolate_take(0).unwrap();
        let [tag, generation, _] = vm.list_values(value).unwrap().try_into().unwrap();
        assert_eq!(tag, vm.intern(kind.name()));
        assert_eq!(generation.integer_value(), Some(Value::MAX_FIXNUM));
    }
}

#[test]
fn text_packets_must_fit_inline_and_carry_no_flags_or_descriptor() {
    let (receiver, sender) = crate::host::socketpair().unwrap();
    let mut peer = Peer::new(receiver);
    let extra_byte = vec![b'x'; INLINE_LIMIT + 1];
    let truncated = vec![b'x'; PACKET];
    for (body, flags, fd, reason) in [
        (extra_byte.as_slice(), 0, None, "inline limit"),
        (truncated.as_slice(), 0, None, "larger than its buffer"),
        (b"text", FLAG_SEALED, None, "must be inline"),
        (b"text", 0, Some(sender.as_fd()), "must be inline"),
    ] {
        assert_refused(&mut peer, &sender, &packet(Kind::Text, 0, flags, body), fd, reason);
    }
}

#[test]
fn a_worker_text_reply_waits_for_socket_space() {
    use std::sync::mpsc::{RecvTimeoutError, channel};
    use std::time::Duration;

    let (worker, parent) = crate::host::socketpair().unwrap();
    rustix::net::sockopt::set_socket_send_buffer_size(&worker, INLINE_LIMIT * 2).unwrap();
    // Fill the worker's socket with equally sized packets before it starts the reply.
    let peer = Peer::new(worker);
    let filler = Payload::Text("x".repeat(INLINE_LIMIT));
    let mut queued = 0;
    loop {
        match peer.send(Kind::Text, 0, &filler, Delivery::Now) {
            Ok(()) => queued += 1,
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => break,
            Err(e) => panic!("filling worker socket: {e}"),
        }
    }
    assert!(queued > 0);
    let (started, sending) = channel();
    let (done, result) = channel();
    let worker = std::thread::spawn(move || {
        let mut vm = Vm::new();
        vm.isolates.parent = Some(peer);
        let value = vm.make_lisp_string(vec![b'y'; INLINE_LIMIT], true);
        started.send(()).unwrap();
        done.send(vm.isolate_post(0, Kind::Text, 17, value).is_ok()).unwrap();
    });
    sending.recv_timeout(Duration::from_secs(5)).unwrap();
    let was_waiting = result.recv_timeout(Duration::from_millis(100));
    for _ in 0..queued {
        crate::host::recv_packet(parent.as_fd(), PACKET).unwrap().unwrap();
    }
    let sent = result.recv_timeout(Duration::from_secs(5));
    let reply = crate::host::recv_packet(parent.as_fd(), PACKET);
    drop(parent);
    worker.join().unwrap();
    assert_eq!(was_waiting, Err(RecvTimeoutError::Timeout));
    assert_eq!(sent, Ok(true));
    let (bytes, fds) = reply.unwrap().unwrap();
    assert!(fds.is_empty());
    assert_eq!(bytes, packet(Kind::Text, 17, 0, &[b'y'; INLINE_LIMIT]));
}

/// A peer that dies with a frame of ours unread: the reset comes first,
/// and its last frame and report still come through, then the close.
#[test]
fn a_peer_dead_with_our_frame_unread_still_delivers_its_last_frames() {
    let (ours, theirs) = crate::host::socketpair().unwrap();
    let mut peer = Peer::new(ours);
    peer.send(Kind::Interrupt, 7, &Payload::None, Delivery::Now).unwrap();
    crate::host::send_packet(theirs.as_fd(), &packet(Kind::Memory, 0, 0, &[]), None).unwrap();
    crate::host::send_packet(theirs.as_fd(), &packet(Kind::Child, 0, 0, &42_i32.to_le_bytes()), None).unwrap();
    drop(theirs);
    let mut reported = Vec::new();
    let mut report = |report| if let Report::Child(pid, _) = report { reported.push(pid) };
    assert!(matches!(peer.receive(&mut report).unwrap(), Received::Frame), "its memory frame");
    assert!(matches!(peer.receive(&mut report).unwrap(), Received::Frame), "its report");
    assert!(matches!(peer.receive(&mut report).unwrap(), Received::Closed), "then the close");
    assert_eq!(peer.inbox.iter().map(|frame| frame.kind).collect::<Vec<_>>(), [Kind::Memory]);
    assert_eq!(reported, [42]);
    assert!(peer.closed);
}
