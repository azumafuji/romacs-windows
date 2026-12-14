//! Convert realized Lisp face attributes to layout colors, decorations and font metrics.
use crate::Result;
use romacs_display_protocol::px;
use romacs_face::{Attribute, Datum, Slot as FaceSlot, Value as FaceValue};
use romacs_layout_input::{BoxLine, Face, Line};

fn named(name: &str) -> Option<[u8; 3]> {
    romacs_display_protocol::x11_color_value(name).map(Into::into)
}

/// The box a face's `:box' value draws, as xfaces.c realize_gui_face reads
/// it: N (t is 1), N pixels high above and below and |N| wide at the
/// sides; (VWIDTH . HWIDTH), the sides' and the top and bottom's own; a
/// colour, 1 pixel in it; a plist of `:line-width' (either form), `:color'
/// and `:style' (`released-button', `pressed-button', or `flat-button', a
/// line in the face's BACKGROUND unless `:color' gives one).  Widths are
/// GNU's, limited to 1000.
fn face_box(slot: &FaceSlot, background: [u8; 3]) -> Option<BoxLine> {
    let width = |n: i64| i16::try_from(n.clamp(-1000, 1000)).ok();
    // A scalar width: |N| at the sides, N above and below.
    let scalar = |n| width(n).map(|w| (w.abs(), w));
    let pair = |head: &[Datum], tail: &Datum| match (head, tail) {
        ([Datum::Int(v)], Datum::Int(h)) => Some((width(*v)?, width(*h)?)),
        _ => None,
    };
    let line = |(vertical, horizontal): (i16, i16)| BoxLine { vertical, horizontal, color: None, style: 1 };
    let boxed = match slot {
        FaceSlot::Set(FaceValue::Int(n)) if *n != 0 => line(scalar(*n)?),
        FaceSlot::Set(FaceValue::Str(name)) => BoxLine { color: named(name), ..line((1, 1)) },
        FaceSlot::Set(FaceValue::Structured(datum)) => match &**datum {
            Datum::Dotted(head, tail) => line(pair(head, tail)?),
            Datum::List(items) => {
                let mut boxed = line((1, 1));
                let mut flat = false;
                for item in items.chunks(2) {
                    match item {
                        [Datum::Symbol(key), Datum::Int(n)] if &**key == ":line-width" => {
                            (boxed.vertical, boxed.horizontal) = scalar(*n)?;
                        }
                        [Datum::Symbol(key), Datum::Dotted(head, tail)] if &**key == ":line-width" => {
                            if let Some(widths) = pair(head, tail) { (boxed.vertical, boxed.horizontal) = widths; }
                        }
                        [Datum::Symbol(key), Datum::Str(name)] if &**key == ":color" => boxed.color = named(name),
                        [Datum::Symbol(key), Datum::Symbol(style)] if &**key == ":style" => match &**style {
                            "released-button" => boxed.style = 2,
                            "pressed-button" => boxed.style = 3,
                            "flat-button" => flat = true,
                            _ => {}
                        },
                        _ => {}
                    }
                }
                // A flat button is a plain line, in the background unless
                // its colour is given.
                if flat { boxed.style = 1; boxed.color = boxed.color.or(Some(background)); }
                boxed
            }
            _ => line((1, 1)),
        },
        _ => return None,
    };
    (boxed.vertical != 0 || boxed.horizontal != 0).then_some(boxed)
}

/// The line a face's `:underline` (UNDERLINE), `:overline` or
/// `:strike-through` value draws, as xfaces.c `realize_gui_face` reads it:
/// t, the face's foreground; a colour, that colour; for an underline a
/// plist of `:color` (a colour, or `foreground-color`) and `:style`
/// (`line`, `double-line`, `wave`, `dots`, `dashes`).  An unknown colour
/// is the foreground, as GNU's is when it cannot be loaded.
fn face_line(slot: &FaceSlot, underline: bool) -> Option<Line> {
    match slot {
        FaceSlot::Set(FaceValue::Str(name)) => Some(Line { style: 1, color: named(name), position: None }),
        FaceSlot::Set(FaceValue::Structured(datum)) if underline => {
            let Datum::List(items) = &**datum else { return Some(Line { style: 1, color: None, position: None }) };
            let (mut style, mut color, mut position) = (1, None, None);
            for pair in items.chunks(2) {
                match pair {
                    [Datum::Symbol(key), Datum::Str(name)] if &**key == ":color" => color = named(name),
                    [Datum::Symbol(key), Datum::Symbol(value)] if &**key == ":style" => {
                        style = match &**value { "double-line" => 2, "wave" => 3, "dots" => 4, "dashes" => 5, _ => 1 };
                    }
                    // `:position t' puts it at the descent line, N that many
                    // pixels above it.
                    [Datum::Symbol(key), Datum::T] if &**key == ":position" => position = Some(0),
                    [Datum::Symbol(key), Datum::Int(n)] if &**key == ":position" =>
                        position = Some(u16::try_from((*n).max(0)).unwrap_or(u16::MAX)),
                    _ => {}
                }
            }
            Some(Line { style, color, position })
        }
        FaceSlot::Set(FaceValue::Bool(true) | FaceValue::Structured(_)) => Some(Line { style: 1, color: None, position: None }),
        _ => None,
    }
}

/// The display's face for realized ATTRS of the face NAME.
pub(in crate::display) fn face_of_attrs(attrs: &romacs_face::Attrs, name: &str) -> Result<Face> {
    let string = |a| match attrs.get(a) {
        FaceSlot::Set(FaceValue::Str(s)) => Ok(s.to_string()),
        _ => Err("face string required".to_owned()),
    };
    let color = |a| -> Result<[u8; 3]> {
        let s = string(a)?;
        named(&s).ok_or_else(|| format!("invalid face colour {s:?} for {name}"))
    };
    let size = match attrs.get(Attribute::Height) {
        FaceSlot::Set(FaceValue::Height(romacs_face::Height::Absolute(h))) => {
            px::signed(*h) * 96.0 / 720.0
        }
        _ => return Err("absolute face height required".into()),
    };
    let symbol = |a| match attrs.get(a) { FaceSlot::Set(FaceValue::Symbol(s)) => Some(s.to_string()), _ => None };
    // xfaces.c realize_gui_face: inverse video swaps the realised colours.
    let inverse = matches!(attrs.get(Attribute::InverseVideo), FaceSlot::Set(FaceValue::Bool(true)));
    let (foreground, background) = (color(Attribute::Foreground)?, color(Attribute::Background)?);
    let (foreground, background) = if inverse { (background, foreground) } else { (foreground, background) };
    let decor = romacs_layout_input::Decor {
        underline: face_line(attrs.get(Attribute::Underline), true),
        overline: face_line(attrs.get(Attribute::Overline), false),
        strike: face_line(attrs.get(Attribute::StrikeThrough), false),
        boxed: face_box(attrs.get(Attribute::Box), background),
    };
    Ok(Face {
        decor,
        foreground,
        background,
        family: string(Attribute::Family)?,
        pixel_size: size,
        weight: symbol(Attribute::Weight).map_or(400, |w| romacs_face::attr::css_weight(&w)),
        italic: symbol(Attribute::Slant).is_some_and(|s| matches!(s.as_str(), "italic" | "i" | "ot" | "oblique" | "o")),
        width: symbol(Attribute::Width).map_or(5, |w| romacs_face::attr::width_class(&w)),
    })
}
