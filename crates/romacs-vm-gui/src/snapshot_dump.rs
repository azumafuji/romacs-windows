//! `ROMACS_SNAPSHOT_DUMP=FILE`: each frame redisplay publishes, appended
//! to FILE as one line, for comparing what two builds publish. Each
//! window's, child frame's, pane headers' and tab bar's snapshot is written
//! as its `Debug` form with every face handle replaced by the face it
//! names: two builds that realise faces in another order, or keep an
//! unused face in a table, publish the same frame. Off unless set.
use romacs_layout_input::{Face, FrameSnapshot};
use std::fmt::Write as _;
use std::io::Write;

fn file() -> Option<&'static std::sync::Mutex<std::fs::File>> {
    static FILE: std::sync::OnceLock<Option<std::sync::Mutex<std::fs::File>>> = std::sync::OnceLock::new();
    FILE.get_or_init(|| {
        let path = std::env::var_os("ROMACS_SNAPSHOT_DUMP")?;
        std::fs::OpenOptions::new().create(true).append(true).open(path).ok().map(std::sync::Mutex::new)
    }).as_ref()
}

/// DEBUG with each `FaceHandle(N)` in it replaced by FACES[N].
fn resolved<F: std::fmt::Debug>(debug: &str, faces: &[F]) -> String {
    let mut out = String::with_capacity(debug.len());
    let mut rest = debug;
    while let Some(at) = rest.find("FaceHandle(") {
        out.push_str(&rest[..at]);
        let tail = &rest[at + "FaceHandle(".len()..];
        let digits = tail.bytes().take_while(u8::is_ascii_digit).count();
        let _ = match tail[..digits].parse::<usize>().ok().and_then(|n| faces.get(n)) {
            Some(face) => write!(out, "Face({face:?})"),
            None => write!(out, "FaceHandle(?{})", &tail[..digits]),
        };
        rest = &tail[digits..];
        rest = rest.strip_prefix(')').unwrap_or(rest);
    }
    out.push_str(rest);
    out
}

/// One snapshot with its own table: its handles resolved, the table left out.
fn line_of<T: Clone + std::fmt::Debug>(snapshot: &T, faces: &[Face], clear: impl FnOnce(&mut T)) -> String {
    let mut bare = snapshot.clone();
    clear(&mut bare);
    resolved(&format!("{bare:?}"), faces)
}

/// FRAME's windows, child frames' windows and bars, one line.
pub(crate) fn dump(frame: &FrameSnapshot) {
    let Some(file) = file() else { return };
    let mut parts = vec![format!("frame {}x{}", frame.width, frame.height)];
    let windows = frame.windows.iter().map(|w| (0, w))
        .chain(frame.children.iter().enumerate().flat_map(|(i, c)| c.windows.iter().map(move |w| (i + 1, w))));
    for (child, placed) in windows {
        let window = line_of(&placed.snapshot, &placed.snapshot.faces, |s| s.faces.clear());
        parts.push(format!("window {child} at {},{} {window}", placed.x, placed.y));
    }
    if let Some(headers) = &frame.pane_headers { parts.push(format!("headers {}", line_of(headers, &headers.faces, |h| h.faces.clear()))); }
    if let Some(bar) = &frame.tab_bar { parts.push(format!("tabs {}", line_of(bar, &bar.faces, |b| b.faces.clear()))); }
    let mut line = parts.join(" | ");
    line.push('\n');
    if let Ok(mut file) = file.lock() { let _ = file.write_all(line.as_bytes()); }
}

#[cfg(test)]
mod tests {
    #[test]
    fn handles_read_as_the_faces_they_name() {
        let line = super::resolved("runs: [FaceHandle(1), FaceHandle(0)], other: FaceHandle(7)", &["plain", "bold"]);
        assert_eq!(line, r#"runs: [Face("bold"), Face("plain")], other: FaceHandle(?7)"#);
    }
}
