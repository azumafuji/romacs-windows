//! Focused two top-level native frame regression on isolated Wayland
//! (`labwc` + `wtype`) and X11 (`Xvfb` + `x11rb` XTEST) displays.
//!
//! Launches one `romacs-vm-gui` instance per backend on a private display only:
//! invokes `make-frame` (`C-x 5 2`) via real native keys, proves both top-level
//! frames reach rendered presentations (`--trace-scene`, `diagnostic:"paint"`,
//! and `ROMACS_PRESENT_TRACE`), types natively into the second frame's own
//! buffer, closes it via native `delete-frame` (`C-x 5 0`), and verifies the
//! first frame continues editing and sees coherent text in the same instance.
//!
//! The shared scenario shows `*nf-one*` in both frames: an edit typed in the
//! second frame paints in both, then the original frame is deleted (F7, a
//! fixture command) and the second frame keeps editing and painting.
//!
//! The close scenario makes the second frame from a command (F6) that
//! selects it and prompts there before the command loop has seen it. The
//! answer, typed natively, paints in that frame; the display server then
//! closes it (labwc's Close binding, X11 `WM_DELETE_WINDOW`) and the first
//! frame keeps editing.
//!
//! The hidden eval scenario types M-: M-p RET in the first frame, recalling
//! a long independent lexical calculation that runs on a pooled worker. While
//! it computes, `C-x 5 2` makes the second frame and F7 (a fixture command)
//! hides the first. The result must reach the user in the second frame as an
//! unclaimed message toast, painted there.
//!
//! The prompt progress scenario parks a command of the first frame (F7) in
//! `call-process` on a child held by a file gate, after it writes its
//! buffer. The second frame prompts (F6) and takes `q`. Opening the gate,
//! with no further input, must finish the parked command while the prompt
//! is still open; the prompt then takes `z` and RET, each where typed.
//!
//! The prompt prefix scenarios hold C-x in the first frame while the second
//! frame's prompt waits on such a child; the suffix `b` comes after the
//! answer, or between the painted `qz` and RET. After the answer, frame 1's
//! C-x 4 waits for a key while frame 2 types `k`; only frame 1's `b` ends it.

#![cfg(target_os = "linux")]

use std::collections::BTreeMap;
use std::path::Path;
use std::time::Duration;

use romacs_infra::display::DisplaySession;
use x11rb::protocol::xproto::Window;

#[path = "support/display_test.rs"]
mod display_test;
#[path = "support/native_frames.rs"]
mod harness;

use harness::{Backend, Key, Session, kv_str, kv_u64, start_wayland, start_x11};

type Kv = BTreeMap<String, String>;

/// Each key of a fixture marker, with the step named on failure.
fn assert_state(label: &str, step: &str, state: &Kv, expected: &[(&str, &str)]) {
    for (key, want) in expected {
        assert_eq!(kv_str(state, key), *want, "{label}: {step}: {key}\n{state:?}");
    }
}

/// The marker's input was CH typed natively into `self-insert-command`.
fn assert_native_char(label: &str, step: &str, state: &Kv, ch: char) {
    let code = u32::from(ch).to_string();
    assert_state(label, step, state, &[
        ("last_event", code.as_str()), ("command", "self-insert-command"), ("kbd_macro", "nil"),
    ]);
}

fn assert_frame2_created(label: &str, frame1_id: u64, frame2_buf: &str, created: &Kv) -> u64 {
    let frame2_id = kv_u64(created, "frame2_id");
    assert_ne!(frame2_id, frame1_id, "{label}: second frame must have distinct frame-id\n{created:?}");
    assert_state(label, "frame 2 created", created, &[
        ("frame2_parent", "nil"), ("frame2_live", "t"), ("frame2_visible", "t"), ("top_frames", "2"),
        ("frame1_buf", "*nf-one*"), ("frame2_buf", frame2_buf),
    ]);
    frame2_id
}

fn assert_frame2_edited(label: &str, frame2_id: u64, edited2: &Kv) {
    assert_eq!(kv_u64(edited2, "selected_frame_id"), frame2_id, "{label}: typing must select frame 2\n{edited2:?}");
    assert_eq!(kv_u64(edited2, "window_frame_id"), frame2_id, "{label}: {edited2:?}");
    assert_state(label, "frame 2 edited", edited2, &[
        ("current_buf", "*nf-two*"), ("selected_buf", "*nf-two*"), ("buf2_text", "TWO_b"),
        ("buf1_text", "ONE_a"), ("top_frames", "2"), ("same_header", "t"),
    ]);
}

/// Both top-level frames, each painted, and native focus in the second.
struct TwoFrames {
    frame1_id: u64,
    frame2_id: u64,
    x11_win1: Option<Window>,
    x11_win2: Option<Window>,
}

/// Type `a` in frame 1, then CREATE; frame 2 shows `FRAME2_BUF` and paints
/// `FRAME2_TEXT`, and native focus moves to it.
fn open_two_frames(s: &mut Session, create: Key, frame2_buf: &str, frame2_text: &str) -> TwoFrames {
    let label = s.label;
    let ready = s.wait_kv("ready", Duration::from_secs(25));
    let frame1_id = kv_u64(&ready, "frame1_id");
    let frame1_width = u32::try_from(kv_u64(&ready, "frame1_width")).expect("frame1 width");
    assert_state(label, "ready", &ready, &[("top_frames", "1"), ("buf1", "*nf-one*")]);

    s.wait_rendered(frame1_id, Some("ONE_"), Duration::from_secs(15));

    let x11_win1 = s.x11().map(|x| {
        let win1 = x.find_initial_window(frame1_width, Duration::from_secs(5))
            .unwrap_or_else(|e| panic!("{label}: {e}\n{}", s.diagnostics()));
        x.focus_window(win1);
        win1
    });

    s.send(Key::Letter('a'));
    let before = s.wait_kv("frame1-before", Duration::from_secs(10));
    assert_eq!(kv_u64(&before, "selected_frame_id"), frame1_id, "{label}: {before:?}");
    assert_state(label, "frame 1 edited", &before, &[("selected_buf", "*nf-one*"), ("text", "ONE_a")]);

    s.wait_rendered(frame1_id, Some("ONE_a"), Duration::from_secs(10));
    let regular = matches!(create, Key::MakeFrame);
    s.send(create);
    let created = s.wait_kv("frame2-created", Duration::from_secs(10));
    let frame2_id = assert_frame2_created(label, frame1_id, frame2_buf, &created);

    let x11_win2 = s.x11().zip(x11_win1).map(|(x, win1)| {
        x.wait_for_second_window(win1, Duration::from_secs(10))
            .unwrap_or_else(|e| panic!("{label}: {e}\n{}", s.diagnostics()))
    });

    s.wait_rendered(frame1_id, Some("ONE_a"), Duration::from_secs(10));
    s.wait_rendered(frame2_id, Some(frame2_text), Duration::from_secs(15));

    if frame2_text == "TWO_" && regular {
        s.assert_title(frame1_id, "*nf-one*");
        s.assert_title(frame2_id, "*nf-two*");
    }
    if let (Some(x), Some(win2)) = (s.x11(), x11_win2) { x.focus_window(win2); }
    let focused2 = s.wait_kv("frame2-focused", Duration::from_secs(10));
    assert_eq!(kv_u64(&focused2, "frame2_id"), frame2_id, "{label}: {focused2:?}");

    TwoFrames { frame1_id, frame2_id, x11_win1, x11_win2 }
}

/// CLOSE the focused second frame, then type `c` natively in the first,
/// which must paint it; frame 2's buffer keeps `BUF2_TEXT` throughout.
fn close_second_then_edit_first(s: &mut Session, t: &TwoFrames, close: Key, buf2_text: &str) {
    let label = s.label;
    let (frame1_id, frame2_id) = (t.frame1_id, t.frame2_id);
    let id1 = frame1_id.to_string();
    s.send(close);
    let deleted = s.wait_kv("frame2-deleted", Duration::from_secs(10));
    assert_eq!(kv_u64(&deleted, "deleted_id"), frame2_id, "{label}: {deleted:?}");
    assert_state(label, "frame 2 deleted", &deleted, &[
        ("frame2_live", "nil"), ("frame1_live", "t"), ("selected_frame_id", id1.as_str()), ("top_frames", "1"),
    ]);

    if let (Some(x), Some(win1)) = (s.x11(), t.x11_win1) {
        x.wait_for_single_window(win1, Duration::from_secs(10))
            .unwrap_or_else(|e| panic!("{label}: {e}\n{}", s.diagnostics()));
        x.focus_window(win1);
    }
    let refocused1 = s.wait_kv("frame1-refocused", Duration::from_secs(10));
    assert_eq!(kv_u64(&refocused1, "frame1_id"), frame1_id, "{label}: {refocused1:?}");

    s.send(Key::Letter('c'));
    let after1 = s.wait_kv("frame1-after", Duration::from_secs(10));
    assert_state(label, "frame 1 edited after close", &after1, &[
        ("selected_frame_id", id1.as_str()), ("window_frame_id", id1.as_str()), ("selected_buf", "*nf-one*"),
        ("buf1_text", "ONE_ac"), ("buf2_text", buf2_text), ("frame2_live", "nil"), ("top_frames", "1"),
    ]);
    assert_native_char(label, "frame 1 edited after close", &after1, 'c');

    s.wait_rendered(frame1_id, Some("ONE_ac"), Duration::from_secs(10));

    s.send(Key::F8);
    let sync = s.wait_kv("sync-done", Duration::from_secs(10));
    s.shutdown();
    assert_state(label, "final", &sync, &[
        ("selected_frame_id", id1.as_str()), ("window_frame_id", id1.as_str()), ("selected_buf", "*nf-one*"),
        ("buf1_text", "ONE_ac"), ("buf2_text", buf2_text), ("frame1_live", "t"), ("frame2_live", "nil"),
        ("top_frames", "1"), ("error_count", "0"),
    ]);
}

fn run_two_frames_regression(
    label: &'static str,
    start: fn(&Path) -> Option<(DisplaySession, Backend)>,
) {
    let Some(mut s) = Session::launch(label, "own", start) else { return };
    let t = open_two_frames(&mut s, Key::MakeFrame, "*nf-two*", "TWO_");

    s.send(Key::Letter('b'));
    let edited2 = s.wait_kv("frame2-edited", Duration::from_secs(10));
    assert_frame2_edited(label, t.frame2_id, &edited2);

    s.wait_rendered(t.frame2_id, Some("TWO_b"), Duration::from_secs(10));
    let output = s.wait_kv("monitor", Duration::from_secs(10));
    assert_eq!(kv_u64(&output, "outputs"), 1);
    // Both private displays are larger than the requested 640x480 window.
    assert!(kv_u64(&output, "width") > 800 && kv_u64(&output, "height") > 600, "{label}: {output:?}");
    close_second_then_edit_first(&mut s, &t, Key::DeleteFrame, "TWO_b");
}

fn run_shared_buffer_regression(
    scenario: &str,
    label: &'static str,
    start: fn(&Path) -> Option<(DisplaySession, Backend)>,
) {
    let Some(mut s) = Session::launch(label, scenario, start) else { return };
    let TwoFrames { frame1_id, frame2_id, x11_win2, .. } = open_two_frames(&mut s, Key::MakeFrame, "*nf-one*", "ONE_a");
    let id2 = frame2_id.to_string();

    s.send(Key::Letter('b'));
    let shared = s.wait_kv("shared-edited", Duration::from_secs(10));
    assert_state(label, "edit from frame 2", &shared, &[
        ("selected_frame_id", id2.as_str()), ("window_frame_id", id2.as_str()), ("selected_buf", "*nf-one*"),
        ("buf1_text", "ONE_ab"), ("frame1_buf", "*nf-one*"), ("frame2_buf", "*nf-one*"),
        ("top_frames", "2"), ("error_count", "0"),
    ]);
    s.wait_rendered(frame2_id, Some("ONE_ab"), Duration::from_secs(10));
    s.wait_rendered(frame1_id, Some("ONE_ab"), Duration::from_secs(10));

    s.send(Key::F7);
    let deleted = s.wait_kv("frame1-deleted", Duration::from_secs(10));
    assert_state(label, "original frame deleted", &deleted, &[
        ("selected_frame_id", id2.as_str()), ("frame1_live", "nil"), ("frame2_live", "t"),
        ("frame2_buf", "*nf-one*"), ("top_frames", "1"), ("error_count", "0"),
    ]);
    if let (Some(x), Some(win2)) = (s.x11(), x11_win2) {
        x.wait_for_single_window(win2, Duration::from_secs(10))
            .unwrap_or_else(|e| panic!("{label}: {e}\n{}", s.diagnostics()));
        x.focus_window(win2);
    }

    s.send(Key::Letter('c'));
    let survivor = s.wait_kv("survivor-edited", Duration::from_secs(10));
    assert_state(label, "edit in surviving frame", &survivor, &[
        ("selected_frame_id", id2.as_str()), ("window_frame_id", id2.as_str()), ("selected_buf", "*nf-one*"),
        ("buf1_text", "ONE_abc"), ("frame1_live", "nil"), ("top_frames", "1"), ("error_count", "0"),
    ]);
    s.wait_rendered(frame2_id, Some("ONE_abc"), Duration::from_secs(10));

    s.send(Key::F8);
    let sync = s.wait_kv("sync-done", Duration::from_secs(10));
    {
        let state = s.wait_kv("reopened", Duration::from_secs(10));
        assert_state(label, "reopened", &state, &[
            ("selected_frame_id", id2.as_str()), ("buf1_text", "ONE_abcagain"), ("top_frames", "1"),
        ]);
        s.wait_rendered(frame2_id, Some("ONE_abcagain"), Duration::from_secs(10));
        if let Some(x) = s.x11() {
            let windows = x.viewable_editor_windows().expect("query reopened server");
            assert_eq!(windows.len(), 1);
            x.focus_window(windows[0].0);
        }
    }
    s.shutdown();
    assert_state(label, "final", &sync, &[
        ("selected_frame_id", id2.as_str()), ("buf1_text", "ONE_abc"), ("frame1_live", "nil"),
        ("frame2_live", "t"), ("top_frames", "1"), ("error_count", "0"),
    ]);
}

fn run_native_close_regression(
    label: &'static str,
    start: fn(&Path) -> Option<(DisplaySession, Backend)>,
) {
    let Some(mut s) = Session::launch(label, "close", start) else { return };
    // The prompt is frame 2's first paint: no command loop pass came between.
    let t = open_two_frames(&mut s, Key::F6, "*nf-two*", "nf-answer:");
    let id2 = t.frame2_id.to_string();

    s.send(Key::Letter('q'));
    let typed = s.wait_kv("prompt-typed", Duration::from_secs(10));
    assert_state(label, "prompt answer typed", &typed, &[("contents", "q"), ("selected_frame_id", id2.as_str())]);
    assert_native_char(label, "prompt answer typed", &typed, 'q');
    s.wait_rendered(t.frame2_id, Some("nf-answer:q"), Duration::from_secs(10));

    s.send(Key::Return);
    let answered = s.wait_kv("prompt-answered", Duration::from_secs(10));
    assert_state(label, "prompt answered", &answered, &[
        ("answer", "q"), ("selected_frame_id", id2.as_str()), ("buf2_text", "TWO_q"), ("kbd_macro", "nil"),
    ]);
    assert!(matches!(kv_str(&answered, "last_event"), "return" | "13"),
        "{label}: prompt must end on a native Return\n{answered:?}");
    s.wait_rendered(t.frame2_id, Some("TWO_q"), Duration::from_secs(10));

    close_second_then_edit_first(&mut s, &t, Key::CloseFocused, "TWO_q");
}

#[test]
fn wayland_two_top_level_frames_render_edit_and_close() {
    run_two_frames_regression("wayland", start_wayland);
}

#[test]
fn x11_two_top_level_frames_render_edit_and_close() {
    run_two_frames_regression("x11", start_x11);
}

#[test]
fn wayland_second_frame_edits_shared_buffer_and_outlives_original() {
    run_shared_buffer_regression("shared", "wayland", start_wayland);
}

#[test]
fn x11_second_frame_edits_shared_buffer_and_outlives_original() {
    run_shared_buffer_regression("shared", "x11", start_x11);
}

#[test]
fn wayland_prompt_in_new_frame_then_compositor_close() {
    run_native_close_regression("wayland", start_wayland);
}

#[test]
fn x11_prompt_in_new_frame_then_window_manager_close() {
    run_native_close_regression("x11", start_x11);
}

#[test]
fn wayland_server_second_frame_outlives_original() {
    run_shared_buffer_regression("server", "wayland-server", start_wayland);
}

#[test]
fn x11_server_second_frame_outlives_original() {
    run_shared_buffer_regression("server", "x11-server", start_x11);
}

fn run_delete_during_command(scenario: &str, label: &'static str, start: fn(&Path) -> Option<(DisplaySession, Backend)>) {
    let Some(mut s) = Session::launch(label, scenario, start) else { return };
    let t = open_two_frames(&mut s, Key::MakeFrame, "*nf-two*", "TWO_");
    close_second_then_edit_first(&mut s, &t, Key::F7, "TWO_");
}

fn run_prompt_peer(label: &'static str, start: fn(&Path) -> Option<(DisplaySession, Backend)>) {
    let Some(mut s) = Session::launch(label, "peer", start) else { return };
    let t = open_two_frames(&mut s, Key::F6, "*nf-two*", "TWO_");
    s.wait_rendered(t.frame1_id, Some("nf-answer:"), Duration::from_secs(10));
    let timeout = Duration::from_secs(10);
    s.send(Key::Letter('b'));
    assert_frame2_edited(label, t.frame2_id, &s.wait_kv("frame2-edited", timeout));
    s.wait_rendered(t.frame2_id, Some("TWO_b"), timeout);
    focus_first(&s, &t);
    s.wait_kv("frame1-refocused", timeout);
    s.send(Key::Letter('q'));
    let typed = s.wait_kv("prompt-typed", timeout);
    assert_native_char(label, "refocused prompt", &typed, 'q');
    s.wait_rendered(t.frame1_id, Some("nf-answer:q"), timeout);
    s.open_gate("timer-gate");
    let tick = s.wait_kv("timer-edited", timeout);
    assert_state(label, "timer edited the peer during the prompt", &tick, &[
        ("minibuffer_depth", "1"), ("prompt_contents", "q"), ("minibuffer_selected", "t"),
    ]);
    s.wait_rendered(t.frame2_id, Some("TWO_bt"), timeout);
    s.send(Key::Return);
    let answer = s.wait_kv("prompt-answered", timeout);
    assert_state(label, "peer command completed", &answer, &[("answer", "q"), ("buf2_text", "TWO_btq")]);
    s.wait_rendered(t.frame2_id, Some("TWO_btq"), timeout);
    s.shutdown();
}

#[test]
fn wayland_caption_deletes_selected_frame() { run_delete_during_command("caption", "wayland", start_wayland); }
#[test]
fn x11_caption_deletes_selected_frame() { run_delete_during_command("caption", "x11", start_x11); }
#[test]
fn wayland_prompt_maps_peer() { run_prompt_peer("wayland", start_wayland); }
#[test]
fn x11_prompt_maps_peer() { run_prompt_peer("x11", start_x11); }

#[test]
fn wayland_failure_event_restores_hidden_frame() { run_delete_during_command("failure", "wayland", start_wayland); }
#[test]
fn x11_failure_event_restores_hidden_frame() { run_delete_during_command("failure", "x11", start_x11); }

fn focus_first(s: &Session, t: &TwoFrames) {
    if let (Some(x), Some(win)) = (s.x11(), t.x11_win1) {
        x.focus_window(win);
    } else {
        s.send(Key::Cycle);
    }
}

fn run_peer_quit(label: &'static str, start: fn(&Path) -> Option<(DisplaySession, Backend)>) {
    let Some(mut s) = Session::launch(label, "quit", start) else { return };
    let t = open_two_frames(&mut s, Key::MakeFrame, "*nf-two*", "TWO_");
    let timeout = Duration::from_secs(10);
    s.send(Key::F7);
    assert_eq!(kv_u64(&s.wait_kv("busy", timeout), "frame"), t.frame2_id);
    // Focus changes in the display server. Lisp cannot dispatch focus-in
    // until the spin ends, so the first press must retain its native target.
    focus_first(&s, &t);
    s.send(Key::Quit);
    let spin = s.wait_kv("spin", timeout);
    assert_state(label, "background command", &spin, &[("result", "finished")]);
    let quit = s.wait_kv("quit", timeout);
    assert_eq!(kv_u64(&quit, "frame"), t.frame1_id);
    assert_state(label, "focused quit", &quit, &[("buffer", "*nf-one*"), ("command", "keyboard-quit")]);
    s.send(Key::Letter('c'));
    s.wait_rendered(t.frame1_id, Some("ONE_ac"), timeout);
    s.shutdown();
}

#[test]
fn wayland_quit_after_native_focus_spares_peer() { run_peer_quit("wayland", start_wayland); }
#[test]
fn x11_quit_after_native_focus_spares_peer() { run_peer_quit("x11", start_x11); }

const EVAL_EXPR: &str = "(let ((n 0)) (dotimes (i 1200000000) (setq n (1+ n))) n)";
const EVAL_VALUE: u64 = 1_200_000_000;

/// M-: M-p RET in frame 1; its worker computes while frame 2 opens and
/// frame 1 hides. The value shows as a toast over frame 2, claimed by no
/// eval chip, and paints there.
fn run_hidden_eval(label: &'static str, start: fn(&Path) -> Option<(DisplaySession, Backend)>) {
    let Some(mut s) = Session::launch(label, "eval", start) else { return };
    let timeout = Duration::from_secs(10);
    let ready = s.wait_kv("ready", Duration::from_secs(25));
    let frame1_id = kv_u64(&ready, "frame1_id");
    let width = u32::try_from(kv_u64(&ready, "frame1_width")).expect("frame1 width");
    s.wait_rendered(frame1_id, Some("ONE_"), Duration::from_secs(15));
    let x11_win1 = s.x11().map(|x| {
        let win = x.find_initial_window(width, Duration::from_secs(5))
            .unwrap_or_else(|e| panic!("{label}: {e}\n{}", s.diagnostics()));
        x.focus_window(win);
        win
    });

    s.send(Key::EvalExpression);
    let prompt = s.wait_kv("eval-minibuf", timeout);
    assert_state(label, "M-: prompt", &prompt, &[("values", "nil"), ("frame1_visible", "t")]);
    s.send(Key::MetaP);
    let recalled = s.wait_kv("eval-recalled", timeout);
    assert_state(label, "M-p recall", &recalled, &[("command", "previous-history-element"), ("expr", EVAL_EXPR)]);
    s.send(Key::Return);
    let submitted = s.wait_kv("eval-submitted", timeout);
    assert_state(label, "RET", &submitted, &[("expr", EVAL_EXPR), ("values", "nil")]);
    let busy = s.wait_kv("eval-busy", timeout);
    assert_state(label, "worker busy", &busy, &[("job_done", "nil"), ("frame1_visible", "t"), ("values", "nil")]);

    s.send(Key::MakeFrame);
    let created = s.wait_kv("frame2-created", timeout);
    let frame2_id = assert_frame2_created(label, frame1_id, "*nf-two*", &created);
    let id2 = frame2_id.to_string();
    let x11_win2 = s.x11().zip(x11_win1).map(|(x, win1)| {
        let win2 = x.wait_for_second_window(win1, timeout)
            .unwrap_or_else(|e| panic!("{label}: {e}\n{}", s.diagnostics()));
        x.focus_window(win2);
        win2
    });
    s.wait_rendered(frame2_id, Some("TWO_"), Duration::from_secs(15));
    assert_eq!(kv_u64(&s.wait_kv("frame2-focused", timeout), "frame2_id"), frame2_id, "{label}");

    s.send(Key::F7);
    let hidden = s.wait_kv("first-hidden", timeout);
    assert_state(label, "frame 1 hidden from frame 2", &hidden, &[
        ("eval_stage", "submitted"), ("job_done", "nil"), ("frame1_visible", "nil"),
        ("selected_frame_id", id2.as_str()), ("error_count", "0"),
    ]);
    if let (Some(x), Some(win2)) = (s.x11(), x11_win2) {
        x.wait_for_single_window(win2, timeout).unwrap_or_else(|e| panic!("{label}: {e}\n{}", s.diagnostics()));
    }

    let message = format!("{EVAL_VALUE} (#o{EVAL_VALUE:o}, #x{EVAL_VALUE:x})");
    let values = format!("({EVAL_VALUE})");
    let done = s.wait_kv("eval-done", Duration::from_mins(1));
    assert_state(label, "M-: done", &done, &[
        ("command", "eval-expression"), ("values", values.as_str()), ("message", message.as_str()),
        ("frame1_visible", "nil"), ("error_count", "0"),
    ]);
    let worker = s.wait_kv("worker-done", timeout);
    assert_state(label, "worker", &worker, &[("state", "done"), ("pending", "0")]);

    let shown = s.wait_kv("eval-shown", timeout);
    let ctx = format!("{label}: result hidden from the user in frame {frame2_id}\nDONE={done:?}\nSHOWN={shown:?}");
    assert_state(label, "result shown", &shown, &[
        ("chip_mode", "t"), ("chip_claim", "nil"), ("chip_shown", "nil"),
        ("selected_frame_id", id2.as_str()), ("frame1_visible", "nil"),
        ("values", values.as_str()), ("message", message.as_str()), ("error_count", "0"),
    ]);
    assert!(kv_str(&shown, "toast_text").split(" ;; ").any(|t| t == message), "{ctx}");
    assert_eq!(kv_u64(&shown, "toast_root"), frame2_id, "{ctx}");
    assert_state(label, "toast visible", &shown, &[("toast_visible", "t")]);
    let needle = format!("#x{EVAL_VALUE:x}");
    s.wait_rendered(frame2_id, Some(needle.as_str()), timeout);
    s.assert_single_result(frame2_id, &needle);
    s.shutdown();
}

#[test]
fn wayland_hidden_eval_result_shows_in_second_frame() { run_hidden_eval("wayland", start_wayland); }
#[test]
fn x11_hidden_eval_result_shows_in_second_frame() { run_hidden_eval("x11", start_x11); }

fn focus_second(s: &Session, t: &TwoFrames) {
    if let (Some(x), Some(win)) = (s.x11(), t.x11_win2) {
        x.focus_window(win);
    } else {
        s.send(Key::Cycle);
    }
}

/// The parked command's end, which the open gate alone must bring while
/// frame 2's prompt holds `q`. On a timeout, RET ends the prompt to tell a
/// turn buried until the minibuffer's end from one never resumed.
fn wait_parked_end(s: &mut Session) -> Kv {
    let label = s.label;
    if let Some(done) = s.try_wait_kv("a-done", Duration::from_secs(5)) { return done; }
    let stuck = s.diagnostics();
    s.send(Key::Return);
    let verdict = match s.try_wait_kv("a-done", Duration::from_secs(5)) {
        Some(late) => format!("buried until the minibuffer ended: it finished only after RET\nLATE={late:?}"),
        None => "never resumed, even after RET ended the prompt".to_owned(),
    };
    panic!("{label}: the gated child returned, but frame 1's parked command did not finish \
            while frame 2's prompt stayed open; {verdict}\n{stuck}");
}

fn run_prompt_progress(label: &'static str, start: fn(&Path) -> Option<(DisplaySession, Backend)>) {
    let Some(mut s) = Session::launch(label, "progress", start) else { return };
    let timeout = Duration::from_secs(10);
    let t = open_two_frames(&mut s, Key::MakeFrame, "*nf-two*", "TWO_");
    let (id1, id2) = (t.frame1_id.to_string(), t.frame2_id.to_string());
    focus_first(&s, &t);
    s.wait_kv("frame1-refocused", timeout);

    s.send(Key::F7);
    let started = s.wait_kv("a-started", timeout);
    assert_state(label, "frame 1 command started", &started, &[
        ("buffer", "*nf-one*"), ("text", "ONE_aw"), ("selected_frame_id", id1.as_str()), ("command", "nf-cmd-progress"),
    ]);
    s.wait_kv("child-started", timeout);

    focus_second(&s, &t);
    s.wait_kv("frame2-refocused", timeout);
    s.send(Key::F6);
    s.wait_rendered(t.frame2_id, Some("nf-answer:"), timeout);
    s.send(Key::Letter('q'));
    let typed = s.wait_kv("prompt-typed-1", timeout);
    assert_state(label, "prompt took q while frame 1 is parked", &typed, &[
        ("contents", "q"), ("selected_frame_id", id2.as_str()),
    ]);
    assert_native_char(label, "prompt took q", &typed, 'q');
    s.wait_rendered(t.frame2_id, Some("nf-answer:q"), timeout);
    assert!(s.try_wait_kv("a-done", Duration::ZERO).is_none(), "{label}: frame 1's command ended before its gate opened");

    s.open_gate("gate");
    s.wait_kv("child-done", timeout);
    let done = wait_parked_end(&mut s);
    assert_state(label, "parked command finished under the open prompt", &done, &[
        ("status", "0"), ("buffer", "*nf-one*"), ("buf1_text", "ONE_awok"), ("buf2_text", "TWO_"), ("error_count", "0"),
    ]);
    assert!(s.try_wait_kv("prompt-answered", Duration::ZERO).is_none(),
        "{label}: frame 2's prompt ended without RET\nDONE={done:?}");

    // The completed edit must reach its own frame without a key or RET
    // in the frame that still owns the prompt.
    s.wait_rendered(t.frame1_id, Some("ONE_awok"), timeout);
    s.send(Key::Letter('z'));
    let typed = s.wait_kv("prompt-typed-2", timeout);
    assert_state(label, "prompt kept its input and selection", &typed, &[
        ("contents", "qz"), ("selected_frame_id", id2.as_str()),
    ]);
    assert_native_char(label, "prompt took z", &typed, 'z');
    s.wait_rendered(t.frame2_id, Some("nf-answer:qz"), timeout);

    s.send(Key::Return);
    let answered = s.wait_kv("prompt-answered", timeout);
    assert_state(label, "prompt answered", &answered, &[
        ("answer", "qz"), ("selected_frame_id", id2.as_str()), ("buf2_text", "TWO_qz"),
        ("buf1_text", "ONE_awok"), ("a_done", "t"), ("kbd_macro", "nil"),
    ]);
    assert!(matches!(kv_str(&answered, "last_event"), "return" | "13"),
        "{label}: prompt must end on a native Return\n{answered:?}");
    s.wait_rendered(t.frame2_id, Some("TWO_qz"), timeout);

    s.send(Key::F8);
    let sync = s.wait_kv("sync-done", timeout);
    s.shutdown();
    assert_state(label, "final", &sync, &[
        ("selected_frame_id", id2.as_str()), ("selected_buf", "*nf-two*"), ("buf1_text", "ONE_awok"),
        ("buf2_text", "TWO_qz"), ("frame1_live", "t"), ("frame2_live", "t"), ("top_frames", "2"), ("error_count", "0"),
    ]);
}

#[test]
fn wayland_parked_command_finishes_under_peer_prompt() { run_prompt_progress("wayland", start_wayland); }
#[test]
fn x11_parked_command_finishes_under_peer_prompt() { run_prompt_progress("x11", start_x11); }

fn prompt_gate_timeout(s: &mut Session, waiting_for: &str) -> ! {
    let stuck = s.diagnostics();
    s.open_gate("gate");
    let child = s.try_wait_kv("child-done", Duration::from_secs(2));
    s.shutdown();
    panic!("{}: timed out waiting for {waiting_for} with the prompt gate closed\nchild after release={child:?}\n{stuck}", s.label);
}

fn block_prompt(s: &mut Session, timeout: Duration) -> TwoFrames {
    let t = open_two_frames(s, Key::MakeFrame, "*nf-two*", "TWO_");
    s.send(Key::F6);
    s.wait_rendered(t.frame2_id, Some("nf-answer:"), timeout);
    s.send(Key::Letter('q'));
    if s.try_wait_kv("child-started", timeout).is_none() { prompt_gate_timeout(s, "prompt child"); }
    t
}

fn edit_beside_prompt(s: &mut Session, t: &TwoFrames, timeout: Duration) {
    focus_first(s, t);
    s.send(Key::Letter('b'));
    if !s.try_wait_rendered(t.frame1_id, Some("ONE_ab"), timeout) { prompt_gate_timeout(s, "frame 1 to paint ONE_ab"); }
}

/// Frame 2's prompt, resumed on `q`, takes the `z` typed after it and paints `qz`.
fn prompt_takes_z(s: &mut Session, t: &TwoFrames, timeout: Duration, resumed: &Kv, status: &str) {
    let label = s.label;
    let id2 = t.frame2_id.to_string();
    let edited = s.wait_kv("shared-edited", timeout);
    assert_eq!(kv_u64(&edited, "selected_frame_id"), t.frame1_id, "{label}: {edited:?}");
    assert_native_char(label, "frame 1 edit", &edited, 'b');
    assert_state(label, "prompt resumed", resumed, &[
        ("status", status), ("selected_frame_id", id2.as_str()), ("minibuffer_depth", "1"),
        ("minibuffer_selected", "t"), ("prompt_contents", "q"),
    ]);
    let typed = s.wait_kv("prompt-typed-2", timeout);
    assert_native_char(label, "prompt key", &typed, 'z');
    assert_state(label, "prompt kept its key", &typed, &[("contents", "qz"), ("selected_frame_id", id2.as_str())]);
    s.wait_rendered(t.frame2_id, Some("nf-answer:qz"), timeout);
}

/// RET in frame 2 answers `qz`; frame 1's text at that moment is returned.
fn answer_prompt(s: &mut Session, t: &TwoFrames, timeout: Duration) -> String {
    let label = s.label;
    let id2 = t.frame2_id.to_string();
    s.send(Key::Return);
    let answer = s.wait_kv("prompt-answered", timeout);
    assert_state(label, "prompt answer", &answer, &[
        ("answer", "qz"), ("selected_frame_id", id2.as_str()), ("buf2_text", "TWO_qz"),
    ]);
    assert!(matches!(kv_str(&answer, "last_event"), "return" | "13"), "{label}: {answer:?}");
    s.wait_rendered(t.frame2_id, Some("TWO_qz"), timeout);
    kv_str(&answer, "buf1_text").to_owned()
}

fn complete_prompt(s: &mut Session, t: &TwoFrames, timeout: Duration, resumed: &Kv, status: &str) {
    prompt_takes_z(s, t, timeout, resumed, status);
    let buf1 = answer_prompt(s, t, timeout);
    assert_eq!(buf1, "ONE_ab", "{}: frame 1's text when the prompt answered", s.label);
}

/// Frame 2 queues z behind its prompt's blocked post-command hook. Frame 1
/// must accept and paint a fresh native edit before the child can return.
fn run_prompt_wait(label: &'static str, start: fn(&Path) -> Option<(DisplaySession, Backend)>) {
    let Some(mut s) = Session::launch(label, "prompt-wait", start) else { return };
    let timeout = Duration::from_secs(10);
    let t = block_prompt(&mut s, timeout);
    s.send(Key::Letter('z'));
    edit_beside_prompt(&mut s, &t, timeout);
    focus_second(&s, &t);
    s.open_gate("gate");
    let resumed = s.wait_kv("prompt-resumed", timeout);
    complete_prompt(&mut s, &t, timeout, &resumed, "0");
    s.shutdown();
}

#[test]
fn wayland_peer_edits_during_prompt_wait() { run_prompt_wait("wayland", start_wayland); }
#[test]
fn x11_peer_edits_during_prompt_wait() { run_prompt_wait("x11", start_x11); }

#[derive(Clone, Copy)]
enum PromptWake { Child, Quit }

fn wake_under_prefix(s: &mut Session, timeout: Duration, wake: PromptWake) -> (Kv, &'static str) {
    match wake {
        PromptWake::Child => {
            s.open_gate("gate");
            s.wait_kv("child-done", timeout);
            (s.wait_kv("prompt-resumed", timeout), "0")
        }
        PromptWake::Quit => {
            s.send(Key::Quit);
            if let Some(resumed) = s.try_wait_kv("prompt-resumed", timeout) { return (resumed, "quit"); }
            // F9 would itself wait behind the prefix. Release the child and
            // let the session guard reap the editor on unwind.
            let stuck = s.diagnostics();
            s.open_gate("gate");
            let child = s.try_wait_kv("child-done", Duration::from_secs(2));
            panic!("{}: C-g did not wake the prompt under C-x\nchild after release={child:?}\n{stuck}", s.label);
        }
    }
}

/// Frame 2's prompt blocks on its child; frame 1 takes `b`, reads C-x and
/// waits for its suffix, while the prompt stays behind its closed gate.
fn hold_prefix(s: &mut Session, timeout: Duration) -> TwoFrames {
    let label = s.label;
    let t = block_prompt(s, timeout);
    edit_beside_prompt(s, &t, timeout);
    s.send(Key::CtrlX);
    let Some(prefix) = s.try_wait_kv("prefix-read", timeout) else { prompt_gate_timeout(s, "frame 1 to read C-x") };
    let id1 = t.frame1_id.to_string();
    assert_state(label, "incomplete prefix", &prefix, &[
        ("frame", &id1), ("buffer", "*nf-one*"), ("keys", "[24]"), ("reads", "1"), ("last_event", "24"), ("kbd_macro", "nil"),
    ]);
    assert!(s.try_wait_kv("prompt-resumed", Duration::ZERO).is_none(), "{label}: prompt left the closed gate");
    t
}

/// Frame 1's one C-x b, its prefix read once, then the final one-suffix state.
fn finish_one_suffix(s: &mut Session, t: &TwoFrames, timeout: Duration, done: &Kv) {
    let label = s.label;
    let id1 = t.frame1_id.to_string();
    assert_state(label, "continued C-x b", done, &[
        ("frame", &id1), ("buffer", "*nf-one*"), ("keys", "[24 98]"), ("reads", "1"),
        ("command", "nf-cmd-suffix"), ("last_event", "98"), ("kbd_macro", "nil"),
    ]);
    s.wait_rendered(t.frame1_id, Some("ONE_ab!"), timeout);
    s.send(Key::F8);
    let sync = s.wait_kv("sync-done", timeout);
    s.shutdown();
    assert_state(label, "one suffix", &sync, &[("buf1_text", "ONE_ab!"), ("buf2_text", "TWO_qz"), ("error_count", "0")]);
}

/// Keep frame 1 in the middle of C-x b until frame 2's answer is painted.
fn run_prompt_prefix(label: &'static str, start: fn(&Path) -> Option<(DisplaySession, Backend)>, wake: PromptWake) {
    let Some(mut s) = Session::launch(label, "prompt-prefix", start) else { return };
    let timeout = Duration::from_secs(10);
    let t = hold_prefix(&mut s, timeout);
    focus_second(&s, &t);
    let (resumed, status) = wake_under_prefix(&mut s, timeout, wake);
    s.send(Key::Letter('z'));
    complete_prompt(&mut s, &t, timeout, &resumed, status);
    assert!(s.try_wait_kv("prefix-done", Duration::ZERO).is_none(), "{label}: prefix ended before its suffix");
    focus_first(&s, &t);
    s.send(Key::Letter('b'));
    let done = s.wait_kv("prefix-done", timeout);
    finish_one_suffix(&mut s, &t, timeout, &done);
}

/// Frame 1 types its suffix while frame 2's resumed prompt still reads, and
/// RET follows in frame 2. C-x b may run under the prompt or right after
/// it, but never in the minibuffer, never twice and never on a later key.
fn run_suffix_under_prompt(label: &'static str, start: fn(&Path) -> Option<(DisplaySession, Backend)>) {
    let Some(mut s) = Session::launch(label, "prompt-prefix", start) else { return };
    let timeout = Duration::from_secs(10);
    let t = hold_prefix(&mut s, timeout);
    focus_second(&s, &t);
    let (resumed, status) = wake_under_prefix(&mut s, timeout, PromptWake::Child);
    s.send(Key::Letter('z'));
    prompt_takes_z(&mut s, &t, timeout, &resumed, status);
    assert!(s.try_wait_kv("prefix-done", Duration::ZERO).is_none(), "{label}: prefix ended before its suffix");
    // No marker may wait between b and RET: the suffix may rightly finish
    // only after the prompt. Key order alone puts b first.
    focus_first(&s, &t);
    s.send(Key::Letter('b'));
    focus_second(&s, &t);
    let buf1 = answer_prompt(&mut s, &t, timeout);
    let done = s.wait_kv("prefix-done", timeout);
    let want = if kv_str(&done, "prompt_answered") == "nil" { "ONE_ab!" } else { "ONE_ab" };
    assert_eq!(buf1, want, "{label}: frame 1's text when the prompt answered disagrees with C-x b's order\n{done:?}");
    finish_one_suffix(&mut s, &t, timeout, &done);
}

#[test]
fn wayland_suffix_before_peer_prompt_answer() { run_suffix_under_prompt("wayland", start_wayland); }
#[test]
fn x11_suffix_before_peer_prompt_answer() { run_suffix_under_prompt("x11", start_x11); }

#[test]
fn wayland_prompt_resumes_during_peer_prefix() { run_prompt_prefix("wayland", start_wayland, PromptWake::Child); }
#[test]
fn x11_prompt_resumes_during_peer_prefix() { run_prompt_prefix("x11", start_x11, PromptWake::Child); }
#[test]
fn wayland_prompt_quit_during_peer_prefix() { run_prompt_prefix("wayland", start_wayland, PromptWake::Quit); }
#[test]
fn x11_prompt_quit_during_peer_prefix() { run_prompt_prefix("x11", start_x11, PromptWake::Quit); }

/// The prompt has returned. A peer calling discard-input while the
/// suffix is queued must leave the unfinished sequence its next key.
fn run_discard_under_prefix(label: &'static str, start: fn(&Path) -> Option<(DisplaySession, Backend)>) {
    let Some(mut s) = Session::launch(label, "prompt-prefix", start) else { return };
    let timeout = Duration::from_secs(10);
    let t = hold_prefix(&mut s, timeout);
    focus_second(&s, &t);
    let (resumed, status) = wake_under_prefix(&mut s, timeout, PromptWake::Child);
    s.send(Key::Letter('z'));
    complete_prompt(&mut s, &t, timeout, &resumed, status);
    s.send(Key::F7);
    s.wait_kv("queue/child-started", timeout);
    s.open_gate("queue/discard");
    focus_first(&s, &t);
    s.send(Key::Letter('b'));
    s.open_gate("queue/gate");
    let discarded = s.wait_kv("discarded", timeout);
    assert_state(label, "key queued before discard", &discarded, &[("pending", "t")]);
    let done = s.wait_kv("prefix-done", timeout);
    finish_one_suffix(&mut s, &t, timeout, &done);
}

#[test]
fn wayland_peer_discard_preserves_parked_suffix() { run_discard_under_prefix("wayland", start_wayland); }
#[test]
fn x11_peer_discard_preserves_parked_suffix() { run_discard_under_prefix("x11", start_x11); }

/// The ordering, after `complete_prompt` (frame 1 parked at C-x, focus in
/// frame 2), as the editor's display connection delivers the keys:
/// 1. F7 holds the VM in place on `queue/gate` (no turn runs, no key is
///    taken). Frame 1 types `4`, frame 2 types `k`, then the gate opens and
///    F7 waits until a key is queued (`4`). C-x resumes with `4` first.
/// 2. Frame 1's key-read hook on `[24 52]` waits until a key is queued
///    again; `4` is taken, so it is `k` (`pending`), and frame 2's buffer
///    is still `TWO_qz`. It then holds in place on `suffix/gate`, while
///    frame 1 types `b` after `k`.
/// 3. The gate opens and the reader asks for its suffix: `k` (frame 2's)
///    is queued at the front and `b` behind it. `k` must self-insert in
///    frame 2, never end C-x 4 (`C-x 4 k` records an error), and `b` must
///    end C-x 4 b in frame 1.
fn run_peer_key_behind_suffix(label: &'static str, start: fn(&Path) -> Option<(DisplaySession, Backend)>) {
    let Some(mut s) = Session::launch(label, "prompt-prefix", start) else { return };
    let timeout = Duration::from_secs(10);
    let t = hold_prefix(&mut s, timeout);
    let (id1, id2) = (t.frame1_id.to_string(), t.frame2_id.to_string());
    focus_second(&s, &t);
    let (resumed, status) = wake_under_prefix(&mut s, timeout, PromptWake::Child);
    s.send(Key::Letter('z'));
    complete_prompt(&mut s, &t, timeout, &resumed, status);
    s.send(Key::F7);
    s.wait_kv("queue/child-started", timeout);
    focus_first(&s, &t);
    s.send(Key::Letter('4'));
    focus_second(&s, &t);
    s.send(Key::Letter('k'));
    s.open_gate("queue/gate");
    s.wait_kv("suffix/child-started", timeout);
    focus_first(&s, &t);
    s.send(Key::Letter('b'));
    s.open_gate("suffix/gate");
    let held = s.wait_kv("suffix-held", timeout);
    assert_state(label, "C-x 4 held", &held, &[
        ("frame", &id1), ("buffer", "*nf-one*"), ("keys", "[24 52]"), ("reads", "1"), ("last_event", "52"),
        ("prompt_answered", "t"), ("pending", "t"), ("buf2_text", "TWO_qz"),
    ]);
    let peer = s.wait_kv("peer-key", timeout);
    assert_native_char(label, "frame 2's key", &peer, 'k');
    assert_state(label, "frame 2's key", &peer, &[("selected_frame_id", &id2), ("selected_buf", "*nf-two*")]);
    let done = s.wait_kv("prefix-done", timeout);
    assert_state(label, "C-x 4 b", &done, &[
        ("frame", &id1), ("buffer", "*nf-one*"), ("keys", "[24 52 98]"), ("reads", "1"),
        ("command", "nf-cmd-suffix"), ("last_event", "98"), ("kbd_macro", "nil"),
    ]);
    s.wait_rendered(t.frame2_id, Some("TWO_qzk"), timeout);
    s.wait_rendered(t.frame1_id, Some("ONE_ab!"), timeout);
    s.send(Key::F8);
    let sync = s.wait_kv("sync-done", timeout);
    s.shutdown();
    assert_state(label, "peer key", &sync, &[("buf1_text", "ONE_ab!"), ("buf2_text", "TWO_qzk"), ("error_count", "0")]);
}

#[test]
fn wayland_peer_key_waits_behind_resumed_suffix() { run_peer_key_behind_suffix("wayland", start_wayland); }
#[test]
fn x11_peer_key_waits_behind_resumed_suffix() { run_peer_key_behind_suffix("x11", start_x11); }
