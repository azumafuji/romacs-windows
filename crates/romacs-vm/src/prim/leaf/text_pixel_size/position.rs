//! Hit testing and visibility over the same row queries used for painting.
use crate::coordinates::text_count;
use crate::layout_view::QueryOpts;
use crate::prim::{Fault, Leaf, Out};
use crate::Value;
use romacs_display_protocol::px;
use romacs_layout_input::{PlacedPos, Query, Reply};

/// Where a window shows a position (`Leaf::placed`): the position, its
/// glyph (x y width height) from the text area's top left, its row's top
/// and height, the row, the characters before it on the row, and the
/// text area's height.
struct Placed { pos: i64, rect: [i64; 4], row: (i64, i64), vpos: i64, col: i64, body: i64, left_hidden: bool }

impl Placed {
    fn from_px(pos: i64, hit: PlacedPos, col: i64, body: f32) -> Self {
        let pixels = |v: f32| px::truncate(v.round());
        Self {
            pos,
            rect: hit.rect.map(pixels),
            row: (pixels(hit.row_y), pixels(hit.row_height)),
            vpos: i64::try_from(hit.vpos).unwrap_or(i64::MAX),
            col,
            body: pixels(body),
            left_hidden: hit.left_hidden,
        }
    }
}

/// A text-area `display` object at a position.
enum DisplayObject { Image(Value), String(Value) }

/// The object carried in a `Posn': an image/surface spec or `(STRING . POS)'.
enum PosnObject { Image(Value), String(Value, usize) }

/// `buffer_posn_from_coords`'s answer.
struct Posn { pos: i64, col: i64, row: i64, dx: i64, dy: i64, width: i64, height: i64, object: Option<PosnObject> }

impl Leaf<'_> {
    /// `Fpos_visible_in_window_p` (window.c:1998): t, nil, or with PARTIALLY
    /// (X Y), or (X Y RTOP RBOT ROWH VPOS) for a partly visible row.
    pub(crate) fn pos_visible_in_window_p(&mut self, pos: Value, window: Value, partially: Value) -> Out {
        let caller = "pos-visible-in-window-p";
        let Some((w, charpos, _)) = self.windows().pos_visible(pos, window, caller)? else { return Ok(Value::NIL) };
        let Some(p) = self.placed(w, charpos)? else { return Ok(Value::NIL) };
        if p.left_hidden && charpos != self.vm.window_point_value(w).map_err(Fault::Error)?.as_integer().map_err(Fault::Error)? {
            return Ok(Value::NIL);
        }
        let header = self.windows().text_area(w, caller).map(|area| area.tab_line + area.header_line)?;
        let (top, bottom) = (p.row.0, p.row.0 + p.row.1);
        let (rtop, rbot) = ((-top).max(0), (bottom - p.body).max(0));
        let fully = rtop == 0 && rbot == 0;
        if partially == Value::NIL { return Ok(Value::from_bool(fully)); }
        // Y counts from the window's top, above its tab and header lines.
        let mut items = vec![p.rect[0], header + p.rect[1]];
        if !fully { items.extend([rtop, rbot, bottom.min(p.body) - top.max(0), p.vpos]); }
        let items = items.into_iter().map(|n| Value::integer(n).map_err(Fault::Error)).collect::<std::result::Result<Vec<_>, _>>()?;
        Ok(self.vm.list_value(&items))
    }

    /// `Fposn_at_point` (keyboard.c:13054): where WINDOW shows POS
    /// (`Leaf::placed`), as posn-at-x-y would name it there. The initial
    /// frame shows nothing, so the answer there is nil.
    pub(crate) fn posn_at_point(&mut self, pos: Value, window: Value) -> Out {
        let caller = "posn-at-point";
        let window = if window == Value::NIL { self.vm.selected_window_value().map_err(Fault::Error)? } else { window };
        let Some((w, charpos, _)) = self.windows().pos_visible(pos, window, caller)? else { return Ok(Value::NIL) };
        let Some(p) = self.placed(w, charpos)? else { return Ok(Value::NIL) };
        if p.left_hidden { return Ok(Value::NIL); }
        let area = self.windows().text_area(w, caller)?;
        // The size of the cursor painted there.
        let [x, y, width, height] = p.rect;
        let mut posn = Posn { pos: p.pos, col: p.col, row: p.vpos, dx: 0, dy: 0, width, height, object: None };
        // At the text area's right edge, as past a truncated row's last
        // glyph, X is on the right fringe (coordinates_in_window): its
        // posn counts X from the window's left edge, column 0, DX from the
        // fringe (make_lispy_position).
        let [left_fringe, _] = self.vm.window_fringe_widths(w).map_err(Fault::Error)?.map(i64::from);
        if area.right_fringe > 0 && x >= area.body_width && x < area.body_width + area.right_fringe {
            let wx = x + left_fringe + area.left_margin * area.column;
            return self.lispy_position(w, Some("right-fringe"), (wx, y), &Posn { col: 0, dx: x - area.body_width, ..posn });
        }
        posn.object = self.display_object(w, area.buffer, p.pos)?.map(|object| match object {
            DisplayObject::Image(spec) => PosnObject::Image(spec),
            DisplayObject::String(string) => PosnObject::String(string, 0),
        });
        self.lispy_position(w, None, (x, y), &posn)
    }

    fn placed(&mut self, w: Value, charpos: i64) -> std::result::Result<Option<Placed>, Fault> {
        if !self.vm.may_lay_out(w).map_err(Fault::Error)? { return Ok(None); }
        let buffer = self.vm.window(w).map_err(Fault::Error)?.buffer;
        self.vm.mirror_shown(buffer).map_err(Fault::Error)?;
        let at = (charpos >= 0).then(|| self.byte_of(buffer, charpos)).transpose()?;
        let point = self.vm.window_point_value(w).map_err(Fault::Error)?.as_integer().map_err(Fault::Error)?;
        let Some(body) = self.vm.window_text_area_height(w).map_err(Fault::Error)? else { return Ok(None) };
        let Some((p, shown)) = self.query_window_placed(w, buffer, body, point, at, |start, target| Query::Visible { start, pos: target })? else { return Ok(None) };
        if p.right_hidden && charpos != point { return Ok(None); }
        let pos = if charpos < 0 { self.position_of(buffer, shown.as_ref().map_or(p.row_start, |s| s.buffer_byte(p.row_start)))? } else { charpos };
        let col = self.col_from_row(buffer, shown.as_ref(), p.row_start, p.byte)?;
        Ok(Some(Placed::from_px(pos, p, col, body)))
    }

    fn col_from_row(&self, buffer: Value, shown: Option<&crate::display::ShownText>, row_start: usize, byte: usize) -> std::result::Result<i64, Fault> {
        let to = byte.max(row_start);
        match shown {
            Some(s) => Ok(text_count(s.text.utf8.get(row_start..to).map_or(0, |t| t.chars().count()))),
            None => Ok(self.position_of(buffer, to)? - self.position_of(buffer, row_start)?),
        }
    }

    /// Run a window-scoped `Query::Visible` or `Query::PositionAtXy` on plain
    /// `BufferView` or fallback `ShownText`.
    fn query_window_placed(
        &mut self, w: Value, buffer: Value, body: f32, point: i64, at: Option<usize>,
        make_query: impl FnOnce(usize, Option<usize>) -> Query,
    ) -> std::result::Result<Option<(PlacedPos, Option<crate::display::ShownText>)>, Fault> {
        let extract = |reply: Option<Reply>| match reply {
            Some(Reply::Visible(p) | Reply::PositionAtXy(p)) => p,
            _ => None,
        };
        if self.vm.is_plain_for_query(w, buffer).map_err(Fault::Error)? {
            let start_pos = self.vm.marker_position_value(self.vm.window(w).map_err(Fault::Error)?.start).map_err(Fault::Error)?.integer_value().unwrap_or(1).max(1);
            let (start, pt) = (self.byte_of(buffer, start_pos)?, self.byte_of(buffer, point)?);
            let opts = QueryOpts { body_height: Some(body), point_byte: Some(pt), ..QueryOpts::default() };
            let p = extract(self.vm.query_plain(w, buffer, opts, make_query(start, at)).map_err(|e| self.vm.rows_fault(e))?);
            return Ok(p.map(|p| (p, None)));
        }
        let (_, height) = self.vm.window_body_size(w).map_err(Fault::Error)?;
        let shown = self.vm.window_text_kept(w, height, None, true, at).map_err(|e| self.vm.rows_fault(e))?;
        if at.is_some_and(|at| at < shown.range.start || at > shown.range.end) { return Ok(None); }
        let pt = self.byte_of(buffer, point)?;
        let pt_byte = if at.is_none() || at == Some(pt) { Some(shown.point_byte) }
            else if !shown.has_segments() { pt.checked_sub(shown.base).filter(|&b| b <= shown.text.utf8.len()) } else { None };
        let opts = QueryOpts { body_height: Some(body), point_byte: pt_byte, ..QueryOpts::default() };
        let p = extract(self.vm.query_shown(w, buffer, &shown, opts, make_query(shown.start_byte(), at.map(|_| shown.point_byte))).map_err(|e| self.vm.rows_fault(e))?);
        Ok(p.map(|p| (p, Some(shown))))
    }

    /// Two pixel coordinates or dimensions as a Lisp pair.
    fn pixel_pair(&mut self, x: i64, y: i64) -> Out {
        let x = Value::integer(x).map_err(Fault::Error)?;
        let y = Value::integer(y).map_err(Fault::Error)?;
        Ok(self.cons(x, y))
    }

    /// `make_lispy_position`'s list for a place of WINDOW: its PART's
    /// symbol, or the buffer position in the text area, at (X . Y), with
    /// what is shown there. (X . Y) counts from the text area's top, below
    /// the header line.
    fn lispy_position(&mut self, window: Value, part: Option<&str>, (x, y): (i64, i64), p: &Posn) -> Out {
        let xy = self.pixel_pair(x, y)?;
        let zero = Value::expect_fixnum(0);
        // A part that shows no buffer text has no position (0).
        let pos = if p.pos == 0 { Value::NIL } else { Value::integer(p.pos).map_err(Fault::Error)? };
        let col_row = self.pixel_pair(p.col, p.row)?;
        let offset = self.pixel_pair(p.dx, p.dy)?;
        let size = self.pixel_pair(p.width, p.height)?;
        let (string, image) = match p.object {
            Some(PosnObject::String(value, at)) => { let at = Value::integer(at).map_err(Fault::Error)?; (self.cons(value, at), Value::NIL) }
            Some(PosnObject::Image(spec)) => (Value::NIL, spec),
            None => (Value::NIL, Value::NIL),
        };
        let place = match part { Some(part) => self.intern(part), None => pos };
        Ok(self.vm.list_value(&[window, place, xy, zero, string, pos, col_row, image, offset, size]))
    }

    /// `Fposn_at_x_y` (keyboard.c:13012): `make_lispy_position` at pixel X, Y
    /// of a frame, or of a window, from its text area's left edge unless
    /// WHOLE. A frame's pixel outside its windows is (FRAME nil (X . Y) 0).
    pub(crate) fn posn_at_x_y(&mut self, x: Value, y: Value, frame_or_window: Value, whole: Value) -> Out {
        let caller = "posn-at-x-y";
        // -1 is allowed for X and Y, as for a pointer left of the frame.
        let coordinate = |v: Value| match v.integer_value() {
            None => Err(Fault::Wrong("fixnump", v)),
            Some(n) if n < -1 => Err(Fault::Wrong("wholenump", v)),
            Some(n) => Ok(n),
        };
        let (x, y) = (coordinate(x)?, coordinate(y)?);
        let (frame, x, y) = self.windows().pixel_of(frame_or_window, x, y, whole == Value::NIL)?;
        let Some(place) = self.windows().at_pixel(frame, x, y, caller)? else {
            let xy = self.pixel_pair(x, y)?;
            return Ok(self.vm.list_value(&[frame, Value::NIL, xy, Value::expect_fixnum(0)]));
        };
        self.position_at(&place, caller)
    }

    /// The position at PLACE: in the text area and its fringes, the glyph
    /// paint's layout puts there (`Leaf::posn_at`); elsewhere only its part.
    fn position_at(&mut self, place: &crate::window::Place, caller: &str) -> Out {
        use crate::window::Part;
        let w = place.window;
        let area = self.windows().text_area(w, caller)?;
        let [left_fringe, _] = self.vm.window_fringe_widths(w).map_err(Fault::Error)?.map(i64::from);
        let text_x = place.x - left_fringe - area.left_margin * area.column;
        let y = place.y - area.tab_line - area.header_line; // GNU's text area: below both lines.
        let part = place.part.name();
        // The column of the text a fringe sits beside.
        let x = match place.part {
            Part::LeftFringe | Part::LeftMargin => 0,
            Part::RightFringe | Part::RightMargin => area.body_width,
            _ => text_x,
        };
        if matches!(place.part, Part::Text | Part::LeftFringe | Part::RightFringe | Part::LeftMargin | Part::RightMargin) {
            let mut p = self.posn_at(w, x, y)?;
            if part.is_none() { return self.lispy_position(w, None, (text_x, y), &p); }
            // From the fringe's or margin's own edge, in the margin's columns.
            let right = matches!(place.part, Part::RightFringe | Part::RightMargin);
            let margin = matches!(place.part, Part::LeftMargin | Part::RightMargin);
            let from = place.x - self.windows().side_edges(w, &area)?[usize::from(right)][usize::from(margin)];
            (p.col, p.dx) = if margin { (from / area.column.max(1), from % area.column.max(1)) } else { (0, from) };
            if !margin { p.dy = y; }
            p.object = None;
            return self.lispy_position(w, part, (place.x, y), &p);
        }
        // GNU's column and row of a band: the window's cell.
        let p = Posn { pos: 0, col: place.x / area.column.max(1), row: place.y / area.line.max(1), dx: place.x, dy: y, width: area.column, height: area.line,
                       object: None };
        self.lispy_position(w, part, (place.x, place.y), &p)
    }

    fn posn_at(&mut self, window: Value, x: i64, y: i64) -> std::result::Result<Posn, Fault> {
        let buffer = self.vm.window(window).map_err(Fault::Error)?.buffer;
        self.vm.mirror_shown(buffer).map_err(Fault::Error)?;
        let fallback = |leaf: &mut Self| -> std::result::Result<Posn, Fault> {
            let area = leaf.windows().text_area(window, "posn-at-x-y")?;
            Ok(Posn { pos: leaf.windows().start_position(window)?, col: 0, row: 0, dx: x, dy: y, width: area.column, height: area.line, object: None })
        };
        if !self.vm.may_lay_out(window).map_err(Fault::Error)? { return fallback(self); }
        let Some(body) = self.vm.window_text_area_height(window).map_err(Fault::Error)? else { return fallback(self) };
        let point = self.vm.window_point_value(window).map_err(Fault::Error)?.as_integer().map_err(Fault::Error)?;
        let Some((hit, shown)) = self.query_window_placed(window, buffer, body, point, None, |win_start, _| Query::PositionAtXy { win_start, x: px::signed(x), y: px::signed(y) })? else { return fallback(self) };
        let buf_byte = shown.as_ref().map_or(hit.byte, |s| s.buffer_byte(hit.byte));
        let pos = self.position_of(buffer, buf_byte)?;
        if hit.right_hidden && pos != point { return Ok(Posn { pos, col: 0, row: 0, dx: 0, dy: 0, width: 0, height: 0, object: None }); }
        let col = self.col_from_row(buffer, shown.as_ref(), hit.row_start, hit.byte)?;
        let placed = Placed::from_px(pos, hit, col, body);
        let (dx, dy) = (if placed.left_hidden { x } else { x - placed.rect[0] }, y - placed.rect[1]);
        let object = match shown.as_ref() {
            Some(s) if !placed.left_hidden && dx >= 0 && y >= placed.row.0 && y < placed.row.0 + placed.row.1 =>
                self.posn_object(window, buffer, pos, dx < placed.rect[2] && dy >= 0 && dy < placed.rect[3], (hit.byte, buf_byte, s))?,
            _ => None,
        };
        Ok(Posn { pos, col: placed.col, row: placed.vpos, dx, dy, width: placed.rect[2], height: placed.rect[3], object })
    }

    /// The `display` object at buffer position POS for a click on its row,
    /// using `laid`'s HIT `(display_byte, buffer_byte, shown)`.
    fn posn_object(
        &mut self, w: Value, buffer: Value, pos: i64, in_glyph: bool,
        (display, byte, shown): (usize, usize, &crate::display::ShownText),
    ) -> std::result::Result<Option<PosnObject>, Fault> {
        match self.display_object(w, buffer, pos)? {
            Some(DisplayObject::Image(spec)) if in_glyph => Ok(Some(PosnObject::Image(spec))),
            Some(DisplayObject::String(string)) => {
                let at = self.vm.str_view(string).and_then(|v| v.as_str())
                    .and_then(|text| shown.string_offset(display, byte, text));
                Ok(at.map(|at| PosnObject::String(string, at)))
            }
            _ => Ok(None),
        }
    }

    /// The `display' image, surface, or non-empty string at buffer position
    /// POS in window W, via one `get-char-property'-style lookup on BUFFER.
    fn display_object(&mut self, w: Value, buffer: Value, pos: i64) -> std::result::Result<Option<DisplayObject>, Fault> {
        let Ok(text) = self.vm.shown_text(buffer) else { return Ok(None) };
        let range = text.accessible();
        let Ok(byte) = self.byte_of(buffer, pos) else { return Ok(None) };
        if byte < range.start.0 || byte >= range.end.0 { return Ok(None); }
        let display = self.vm.known_symbol(crate::known::Known::Display);
        let spec = self.with_buffer(buffer, |leaf| leaf.vm.char_property_at_byte(buffer, byte, display, Some(w)).map_err(Fault::Error))?.0;
        if self.vm.str_view(spec).is_some_and(|view| view.chars > 0) {
            return Ok(Some(DisplayObject::String(spec)));
        }
        if !self.vm.ui.window_system_open() { return Ok(None); }
        let Some((head, _)) = self.pair(spec) else { return Ok(None) };
        let (image, surface) = (self.intern("image"), self.intern("surface"));
        let ok = (head == image && self.image_spec(spec)?.is_some())
            || (head == surface && self.surface_glyph(spec).is_some());
        Ok(ok.then_some(DisplayObject::Image(spec)))
    }
}
