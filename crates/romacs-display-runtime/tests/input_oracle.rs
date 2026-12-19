//! Compare the actual input cutoff against the executable Lean model.
//! Run explicitly with `ROMACS_INPUT_ORACLE` pointing at the `input-oracle`
//! binary built in `lean/`. No proof toolchain is needed by normal builds.

use std::collections::HashSet;
use std::process::Command;

use romacs_display_protocol::input_progress::InputDelivery;
use romacs_display_runtime::host_types::FrontendKey;
use romacs_display_runtime::thread_comm::{
    InputCutoff, InputEvent, PointerAction, PointerPosition, PointerTarget, PositionedPointerInput,
};

fn tracked(event: InputEvent, generation: u64) -> InputEvent {
    if generation == 0 {
        return event;
    }
    InputEvent::Tracked {
        delivery: InputDelivery::new().with_generation(generation),
        event: Box::new(event),
    }
}

fn key(root: u64) -> InputEvent {
    InputEvent::Key {
        key: FrontendKey::Character('a'),
        modifiers: 0,
        pressed: true,
        emacs_frame_id: root,
    }
}

fn click(root: u64) -> InputEvent {
    InputEvent::PositionedPointer(PositionedPointerInput {
        position: PointerPosition {
            x: 0.0,
            y: 0.0,
            target_frame_id: root,
        },
        target: PointerTarget::Unpresented,
        action: PointerAction::Button {
            button: 1,
            pressed: true,
            modifiers: 0,
        },
    })
}

fn decisions(cutoff: &InputCutoff, input: fn(u64) -> InputEvent) -> String {
    let mut bits = String::new();
    for root in [Some(0), Some(1), Some(2), None] {
        for generation in 0..=cutoff.current() + 1 {
            let event = root.map_or(
                InputEvent::WindowFocus {
                    focused: true,
                    emacs_frame_id: 2,
                },
                input,
            );
            let event = tracked(event, generation);
            let pending = cutoff.is_discarded_at(&event, cutoff.current());
            for drops in [cutoff.is_discarded(&event), pending] {
                bits.push(if drops { '0' } else { '1' });
            }
        }
    }
    bits
}

fn replay(history: &[&str]) -> InputCutoff {
    let cutoff = InputCutoff::default();
    assert!(history.len() <= 4);
    for code in history {
        assert!(matches!(
            *code,
            "-" | "0" | "1" | "2" | "01" | "02" | "12" | "012" | "212"
        ));
        let roots: Vec<_> = code
            .bytes()
            .filter(|&b| b != b'-')
            .map(|b| u64::from(b - b'0'))
            .collect();
        let next = cutoff.current() + 1;
        assert_eq!(cutoff.discard_except(&roots), next);
        assert_eq!(cutoff.current(), next);
    }
    cutoff
}

#[test]
#[ignore = "requires lake build input-oracle in lean/"]
fn every_short_discard_history_matches_lean() {
    let binary = std::env::var_os("ROMACS_INPUT_ORACLE").expect("set ROMACS_INPUT_ORACLE");
    let output = Command::new(binary)
        .output()
        .expect("run the Lean input oracle");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let rows = String::from_utf8(output.stdout).unwrap();
    let mut seen = HashSet::new();
    for row in rows.lines() {
        let mut history: Vec<_> = row.split_ascii_whitespace().collect();
        let bits = history.pop().expect("missing oracle decisions");
        let cutoff = replay(&history);
        assert_eq!(decisions(&cutoff, key), bits, "keys after {history:?}");
        assert_eq!(decisions(&cutoff, click), bits, "clicks after {history:?}");
        assert!(seen.insert(history), "duplicate history");
    }
    // Nine possible reader lists per discard, including the duplicate root.
    assert_eq!(seen.len(), (0..=4).map(|n| 9_usize.pow(n)).sum::<usize>());
}
