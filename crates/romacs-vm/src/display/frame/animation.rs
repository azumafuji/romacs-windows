//! Freeze Lisp text animations against the same window positions as the frame.
use crate::{Result, Value, Vm, coordinates::{CharOffset, text_count}, data::Object, prim::Leaf};
use romacs_display_protocol::text_animation::{MarkStyle, TextAnimation, TextAnimationKind};

fn natural(value: Value) -> Result<u64> {
    value.integer_value().and_then(|n| u64::try_from(n).ok()).ok_or_else(|| "natural number required".into())
}

fn extent(value: Value) -> Result<u32> {
    u32::try_from(natural(value)?).map_err(|_| "text animation extent out of range".into())
}

impl Vm {
    /// The text animations the display draws over the frame being frozen
    /// (`romacs_display_protocol::text_animation`): `romacs-animate--elements`,
    /// which lisp/ui/romacs-animate.el keeps, a list of (KEY WINDOW BUFFER
    /// START COLS ROWS FPS MOVING KIND), each while WINDOW is live and shows
    /// BUFFER, keyed by KEY and WINDOW.  START is the buffer position (or
    /// marker) where the block's first row begins.  MOVING is t, nil (held
    /// where it is) or `still` (motion is off: its still frame).  KIND is
    /// (logo CELL-ASPECT EPOCH [RIBBON-FACE]), (working WORK EPOCH FACE BEATS), or one a
    /// GPU draws over the block from START's character on
    /// (`text_overlay_kind`).
    /// They travel with the frame, so each frame the display shows says
    /// which animations it has: none once the buffer is no longer shown.
    /// The block's row in WINDOW is counted here, from the window start
    /// this frame's redisplay chose: a command that scrolls (M->, C-v,
    /// recenter) moves the start after Lisp's hooks have run, so no Lisp
    /// can know it.  A block out of the window's rows holds its motion.
    ///
    /// # Errors
    /// Rejects malformed animation entries and invalid markers or face names.
    pub fn text_animations(&mut self) -> Result<Vec<(u64, TextAnimation)>> {
        let slot = self.known_slot(crate::known::Known::AnimateElements);
        let list = self.variable_value(slot).unwrap_or(Value::NIL);
        if list == Value::NIL || list == Value::UNBOUND { return Ok(vec![]); }
        let still = self.intern("still");
        let mut animations = vec![];
        for entry in self.list_values(list)? {
            let fields = self.list_values(entry)?;
            let [key, window, buffer, start, cols, rows, fps, moving, kind] = fields[..] else { return Err("bad text animation entry".into()) };
            let shown = match self.object_if(window) {
                Some(Object::Window(w)) => w.buffer == buffer,
                _ => false,
            };
            if !shown { continue; }
            let rows = extent(rows)?;
            // A marker of the caller's, read as this frame freezes: one
            // detached or in another buffer places nothing.
            let start = if let Some(position) = start.integer_value() { position } else {
                if self.marker(start)?.buffer != buffer { continue; }
                let Some(position) = self.marker_position_value(start)?.integer_value() else { continue };
                position
            };
            let (byte, top, in_view) = self.text_animation_row(window, start, rows)?;
            let kind = self.text_animation_kind(kind)?;
            // Keyed by animation and window: each window showing one has its
            // own motion.
            let window = self.window(window)?.id;
            // A working thread, or a kind drawn over the text, is placed by
            // the host where its layout lays START: a byte of the text it published.
            let anchor = if matches!(kind, TextAnimationKind::Logo { .. }) { None } else {
                let Some(anchor) = self.display_state.published_byte(window, byte) else { continue };
                Some(anchor)
            };
            animations.push(((natural(key)? << 32) | (window & 0xffff_ffff), TextAnimation {
                window, top, cols: extent(cols)?, rows, anchor, rise: None, row_byte: None,
                fps: extent(fps)?, moving: (anchor.is_some() || in_view) && moving != Value::NIL && moving != still,
                still: moving == still, kind,
            }));
        }
        Ok(animations)
    }
    /// The kind of a text animation entry, KIND: (logo CELL-ASPECT EPOCH [RIBBON-FACE]) or
    /// (working WORK EPOCH FACE BEATS), its faces read as this frame
    /// freezes, so a theme switch recolours it.
    fn text_animation_kind(&mut self, kind: Value) -> Result<TextAnimationKind> {
        let logo = self.intern("logo");
        let working = self.intern("working");
        Ok(match self.list_values(kind)?[..] {
            [head, cell_aspect, epoch, ref ribbon @ ..] if head == logo && ribbon.len() <= 1 => {
                let cell_aspect = Leaf::new(self).number_value(cell_aspect).ok_or("number required")?;
                // Its colours are faces, so the landing follows the theme.
                let colours = romacs_display_protocol::text_animation::LogoColours {
                    mark: self.display_face("romacs-landing-mark")?.foreground,
                    word: self.display_face("romacs-landing-word")?.foreground,
                    ribbon: ribbon.first().map(|face| {
                        let name = self.symbol_name_of(*face).ok_or("face symbol required")?;
                        self.display_face(&name).map(|f| f.foreground)
                    }).transpose()?,
                };
                TextAnimationKind::Logo { cell_aspect, epoch: natural(epoch)?, colours }
            }
            // (working WORK EPOCH FACE BEATS): lisp/ui/romacs-working.el's
            // thread, in FACE's foreground.
            [head, work, epoch, face, beats] if head == working => {
                use romacs_logo::working::Work;
                let work = match self.symbol_name_of(work).as_deref() {
                    Some("running") => Work::Running,
                    Some("waiting") => Work::Waiting,
                    Some("failed") => Work::Failed,
                    _ => Work::Idle,
                };
                let face = self.symbol_name_of(face).ok_or("face symbol required")?;
                TextAnimationKind::Working { work, beats: natural(beats)?, epoch: natural(epoch)?,
                                             colour: self.display_face(&face)?.foreground,
                                             bead: self.display_face("default")?.foreground }
            }
            ref items => self.text_overlay_kind(items)?.ok_or("bad text animation kind")?,
        })
    }
    /// The kind ITEMS (a kind's head and arguments) name among those a GPU
    /// draws over the block (`TextAnimationKind::overlaid'), their faces'
    /// foregrounds read as this frame freezes: (mark STYLE EPOCH FACE
    /// ACCENT-FACE), STYLE `glitch', `fade' or `spin'; (rule-sweep EPOCH
    /// FACE ACCENT-FACE LOOPING); (flash EPOCH FACE DURATION-MS), 240 ms
    /// when DURATION-MS is nil; (beacon EPOCH FACE).  None for another.
    fn text_overlay_kind(&mut self, items: &[Value]) -> Result<Option<TextAnimationKind>> {
        let Some((&head, args)) = items.split_first() else { return Ok(None) };
        let head = self.symbol_name_of(head).unwrap_or_default();
        Ok(Some(match (head.as_str(), args) {
            ("mark", &[style, epoch, face, accent]) => {
                let style = match self.symbol_name_of(style).as_deref() {
                    Some("fade") => MarkStyle::Fade,
                    Some("spin") => MarkStyle::Spin,
                    _ => MarkStyle::Glitch,
                };
                TextAnimationKind::Mark { style, epoch: natural(epoch)?, colour: self.face_colour(face)?, accent: self.face_colour(accent)? }
            }
            ("rule-sweep", &[epoch, face, accent, looping]) => TextAnimationKind::RuleSweep {
                epoch: natural(epoch)?, colour: self.face_colour(face)?, accent: self.face_colour(accent)?, looping: looping != Value::NIL,
            },
            ("flash", &[epoch, face, duration]) => TextAnimationKind::Flash {
                epoch: natural(epoch)?, colour: self.face_colour(face)?,
                duration_ms: if duration == Value::NIL { 240 } else { u32::try_from(natural(duration)?).unwrap_or(u32::MAX) },
            },
            ("beacon", &[epoch, face]) => TextAnimationKind::Beacon { epoch: natural(epoch)?, colour: self.face_colour(face)? },
            _ => return Ok(None),
        }))
    }
    /// FACE's foreground as this frame freezes, FACE a face symbol.
    fn face_colour(&mut self, face: Value) -> Result<[u8; 3]> {
        let face = self.symbol_name_of(face).ok_or("face symbol required")?;
        Ok(self.display_face(&face)?.foreground)
    }
    /// START's buffer byte and row relative to the window start, and
    /// whether any of the block's ROWS is visible. Count just enough
    /// newlines to decide visibility.
    fn text_animation_row(&mut self, window: Value, start: i64, rows: u32) -> Result<(usize, i32, bool)> {
        let w = self.window(window)?;
        let (buffer, marker) = (w.buffer, w.start);
        let window_rows = w.height / self.window_state.line.max(1);
        let window_start = self.marker_position_value(marker)?.integer_value().unwrap_or(1);
        let Ok(b) = self.shown_text(buffer) else { return Err("buffer required".into()) };
        let byte = |pos: i64| {
            let at = CharOffset::from_position(pos.max(1)).unwrap_or(CharOffset(b.len_chars()));
            b.byte_of_char(CharOffset(at.0.min(b.len_chars()))).map(|b| b.0)
        };
        let at = byte(start)?;
        let first = byte(window_start)?;
        let limit = rows.max(window_rows) as usize;
        let lines = text_count(crate::window::newlines(b, at.min(first), at.max(first), limit));
        let top = if start <= window_start { -lines } else { lines };
        let visible = -top < i64::from(rows) && top < i64::from(window_rows);
        Ok((at, i32::try_from(top).map_err(|_| "text animation row out of range")?, visible))
    }
}

#[cfg(test)]
mod tests {
    use super::{Value, Vm, extent};

    #[test]
    fn animation_extents_reject_truncation_at_the_host_boundary() {
        assert_eq!(extent(Value::integer(u32::MAX).unwrap()), Ok(u32::MAX));
        assert!(extent(Value::integer(-1).unwrap()).is_err());
        let mut vm = Vm::new();
        vm.set_frame_geometry(400, 200, 20, 10).unwrap();
        vm.eval_source("(setq romacs-animate--elements (list (list 1 (selected-window) (current-buffer) 1 1 4294967296 60 t '(logo 1 1))))").unwrap();
        assert_eq!(vm.text_animations().unwrap_err(), "text animation extent out of range");
    }
}
