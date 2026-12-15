//! Compute the frame parameter alist, preserving GNU's insertion order.
use super::{Fault, Leaf, Value, leaf};
use crate::frame::ChildGeometry;

type Alist = Vec<(Value, Value)>;

fn store(alist: &mut Alist, key: Value, value: Value) {
    if let Some(entry) = alist.iter_mut().find(|(k, _)| *k == key) {
        entry.1 = value;
    } else {
        alist.insert(0, (key, value));
    }
}

/// Build the stored alist plus GNU's computed entries. Reading one parameter
/// only realizes the font for keys that require it, since realizing the
/// default face also applies pending face edits.
pub(super) fn frame_alist(
    cx: &mut Leaf<'_>,
    frame: Value,
    parameter: Option<Value>,
) -> std::result::Result<Alist, Fault> {
    let mut alist = cx.windows().frame_parameter_entries(frame)?;
    let font = if let Some(key) = parameter {
        if cx.kind(key) != leaf::Kind::Symbol {
            return Err(Fault::Wrong("symbolp", key));
        }
        cx.symbol_name(key)
            .is_ok_and(|name| matches!(name.as_str(), "font" | "font-backend" | "window-system"))
    } else {
        true
    };
    let name_key = cx.intern("name");
    let name = alist
        .iter()
        .find(|(k, _)| *k == name_key)
        .map_or(Value::NIL, |(_, v)| *v);
    alist.retain(|(k, _)| *k != name_key);
    default_colours(cx, frame, &mut alist)?;
    if font {
        font_parameters(cx, &mut alist)?;
    }
    store(&mut alist, name_key, name);
    let (cols, lines) = cx.windows().frame_text_size(frame)?;
    store(&mut alist, cx.intern("height"), Value::expect_fixnum(lines));
    store(&mut alist, cx.intern("width"), Value::expect_fixnum(cols));
    store(&mut alist, cx.intern("modeline"), Value::TRUE);
    if let Some(geometry) = cx.windows().child_geometry(frame)? {
        child_parameters(cx, frame, geometry, &mut alist)?;
    } else {
        top_parameters(cx, frame, &mut alist)?;
    }
    Ok(alist)
}

/// The initial terminal's "tty" or the display's font for the default face.
fn font_parameters(cx: &mut Leaf<'_>, alist: &mut Alist) -> std::result::Result<(), Fault> {
    if let Some(name) = super::font::frame_font(cx)? {
        let name = cx.string(&name);
        store(alist, cx.intern("font"), name);
        let backend = cx.intern(super::font::BACKEND);
        let backends = cx.cons(backend, Value::NIL);
        store(alist, cx.intern("font-backend"), backends);
        let window_system = cx.windows().window_system(Value::NIL)?;
        store(alist, cx.intern("window-system"), window_system);
    } else {
        let tty = cx.string("tty");
        store(alist, cx.intern("font"), tty);
    }
    Ok(())
}

fn default_colours(
    cx: &mut Leaf<'_>,
    frame: Value,
    alist: &mut Alist,
) -> std::result::Result<(), Fault> {
    // A child frame showing another's faces has that frame's default
    // colours; else tty_color_name of the initial terminal's unspecified
    // default pixels.
    let live = cx.windows().decode_live_frame(frame)?;
    let owner = cx.face_owner(live)?;
    let shown = if owner == live {
        vec![]
    } else {
        cx.windows().frame_parameter_entries(owner)?
    };
    for (key, unspecified) in [
        ("foreground-color", "unspecified-fg"),
        ("background-color", "unspecified-bg"),
    ] {
        let key = cx.intern(key);
        let colour = |cx: &Leaf<'_>, (k, v): &(Value, Value)| {
            *k == key && matches!(cx.kind(*v), leaf::Kind::String | leaf::Kind::Bytes)
        };
        if !alist.iter().any(|e| colour(cx, e)) {
            let value = match shown.iter().find(|e| colour(cx, e)) {
                Some(&(_, v)) => v,
                None => cx.string(unspecified),
            };
            store(alist, key, value);
        }
    }
    Ok(())
}

fn child_parameters(
    cx: &mut Leaf<'_>,
    frame: Value,
    geometry: ChildGeometry,
    alist: &mut Alist,
) -> std::result::Result<(), Fault> {
    // A child frame's place in its parent and the parameters GNU
    // computes for it (pgtkfns.c x-create-frame).
    let child = cx.windows().decode_live_frame(frame)?;
    let parent = cx.windows().frame_parent(child)?;
    store(alist, cx.intern("parent-frame"), parent);
    store(
        alist,
        cx.intern("left"),
        Value::expect_fixnum(geometry.left),
    );
    store(alist, cx.intern("top"), Value::expect_fixnum(geometry.top));
    let mini = cx.windows().frame_minibuffer_window(child)?;
    store(alist, cx.intern("minibuffer"), mini);
    let visible = Value::from_bool(cx.windows().frame_visible(child)?);
    store(alist, cx.intern("visibility"), visible);
    for key in ["child-frame-border-width", "internal-border-width"] {
        let key = cx.intern(key);
        if !alist
            .iter()
            .any(|(k, v)| *k == key && v.integer_value().is_some())
        {
            store(alist, key, Value::expect_fixnum(geometry.border));
        }
    }
    for key in ["no-accept-focus", "unsplittable"] {
        let key = cx.intern(key);
        if !alist.iter().any(|(k, _)| *k == key) {
            store(alist, key, Value::NIL);
        }
    }
    store(alist, cx.intern("menu-bar-lines"), Value::expect_fixnum(0));
    store(alist, cx.intern("tab-bar-lines"), Value::expect_fixnum(0));
    for (key, value) in cx.windows().frame_buffer_parameters(frame)? {
        store(alist, key, value);
    }
    Ok(())
}

fn top_parameters(
    cx: &mut Leaf<'_>,
    frame: Value,
    alist: &mut Alist,
) -> std::result::Result<(), Fault> {
    store(alist, cx.intern("unsplittable"), Value::NIL);
    for (key, value) in cx.windows().frame_buffer_parameters(frame)? {
        store(alist, key, value);
    }
    // make_initial_frame: one menu-bar line while menu-bar-mode is on.
    let menu = cx.intern("menu-bar-mode");
    let lines = i64::from(cx.variable_value(menu)?.is_some_and(|v| v != Value::NIL));
    store(
        alist,
        cx.intern("menu-bar-lines"),
        Value::expect_fixnum(lines),
    );
    let (fringes, tab_bar_lines) = cx.windows().frame_chrome(frame)?;
    store(
        alist,
        cx.intern("tab-bar-lines"),
        Value::expect_fixnum(tab_bar_lines),
    );
    // Fframe_parameters: t for a mini-window of its own, else the window
    // it borrows.
    let mini = cx.windows().frame_minibuffer_window(frame)?;
    let own = cx.windows().window_frame_of(mini)? == cx.windows().decode_live_frame(frame)?;
    store(
        alist,
        cx.intern("minibuffer"),
        if own { Value::TRUE } else { mini },
    );
    let visibility = if cx.windows().frame_visible(frame)? {
        Value::TRUE
    } else if cx.windows().frame_iconified(frame)? {
        cx.intern("icon")
    } else {
        Value::NIL
    };
    store(alist, cx.intern("visibility"), visibility);
    store(alist, cx.intern("no-accept-focus"), Value::NIL);
    // A window-system frame stores every parameter it has a handler for,
    // nil when unset (pgtkfns.c:1599 gui_default_parameter), and reports
    // its fringes' widths (gui_report_frame_params).
    if cx.windows().window_system(frame)? != Value::NIL {
        window_system_parameters(cx, alist, fringes);
    }
    Ok(())
}

fn window_system_parameters(cx: &mut Leaf<'_>, alist: &mut Alist, [left, right]: [u32; 2]) {
    store(alist, cx.intern("left-fringe"), Value::expect_fixnum(left));
    store(
        alist,
        cx.intern("right-fringe"),
        Value::expect_fixnum(right),
    );
    for key in [
        "alpha",
        "alpha-background",
        "borders-respect-alpha-background",
    ] {
        let key = cx.intern(key);
        if !alist.iter().any(|(k, _)| *k == key) {
            alist.insert(0, (key, Value::NIL));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Fault, Leaf, Value, frame_alist};

    #[test]
    fn initial_frame_reports_fresh_parameters_in_gnu_order() -> crate::Result<()> {
        let mut vm = crate::Vm::new();
        let value = vm.eval_source_raw(
            r#"(progn
                 (modify-frame-parameters nil '((name . "first") (name . "later")))
                 (let ((a (frame-parameters)) (b (frame-parameters)))
                   (list (frame-parameter nil 'name)
                         (car (car a)) (car (car (cdr a)))
                         (eq a b) (eq (car a) (car b))
                         (frame-parameter nil 'visibility)
                         (frame-parameter nil 'minibuffer))))"#,
        )?;
        assert_eq!(
            vm.display(value)?,
            r#"("first" no-accept-focus visibility nil nil t t)"#
        );
        Ok(())
    }

    #[test]
    fn frame_parameter_checks_the_frame_before_the_key() {
        let mut vm = crate::Vm::new();
        let mut cx = Leaf::new(&mut vm);
        let key = Value::expect_fixnum(1);
        assert!(matches!(
            frame_alist(&mut cx, Value::TRUE, Some(key)),
            Err(Fault::Wrong("framep", Value::TRUE))
        ));
        assert!(
            matches!(frame_alist(&mut cx, Value::NIL, Some(key)), Err(Fault::Wrong("symbolp", v)) if v == key)
        );
    }
}
