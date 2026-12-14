//! Each frame's `buffer-list` and `buried-buffer-list` against pinned GNU:
//! recorded by selecting a window, moved by burying, dropped by a kill and
//! set by `modify-frame-parameters`, and read first by `buffer-list` and
//! `other-buffer` of the frame (`frame_buffer_lists.el`), evaluated form by
//! form in one session over a host that shows two top-level frames, and
//! compared, as printed, with pinned GNU X11's answers
//! (`frame_buffer_lists.gnu`, `child_frames_oracle.py --probe`).
use romacs_vm::Vm;
#[path = "support/gui_probe.rs"]
#[expect(dead_code, reason = "uses a prelude-only VM for the probe")]
mod gui_probe;

#[path = "support/frame_session.rs"]
mod frame_session;
use frame_session::session;

#[path = "support/frame_cases.rs"]
mod frame_cases;

/// The probe's forms whose answer differs from pinned GNU's, each run
/// after BEFORE.
fn differences(vm: &mut Vm, before: &str) -> Vec<String> {
    let probe = include_str!("frame_buffer_lists.el");
    let expected: Vec<&str> = gui_probe::forms(include_str!("frame_buffer_lists.gnu")).collect();
    frame_cases::differences(
        vm,
        probe,
        &expected,
        Some(before),
        "frame_buffer_lists.gnu is stale: rerun child_frames_oracle.py --probe",
    )
}

#[test]
fn frame_buffer_lists_match_pinned_gnu() {
    let failures = differences(&mut session(true), "nil");
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// The lists are the frames' own roots: a collection at every allocation,
/// and a full one before each form, leaves every answer GNU's.
#[test]
fn frame_buffer_lists_survive_collections() {
    let mut vm = session(true);
    vm.set_collection_floor(1);
    let failures = differences(&mut vm, "(garbage-collect)");
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}
