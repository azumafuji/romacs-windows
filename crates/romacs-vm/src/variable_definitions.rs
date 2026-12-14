//! Lower variable-defining macros to ordinary Lisp. Only a keymap string
//! read as a rooted object needs access to its originating heap.
use crate::handle::FormObject;
use crate::repr::{call, nil, progn, quote, sym};
use crate::{Form, NameSet, Result, expand};

pub(super) fn lower(head: &str, args: &[Form], object_chars: impl Fn(&FormObject) -> Option<Vec<u32>>) -> Result<Form> {
    let (name, rest) = args.split_first().ok_or("variable definition requires a symbol")?;
    name.sym()?;
    match (head, rest) {
        ("defvar-local", [_] | [_, _]) => Ok(progn(vec![
            call("defvar", args.to_vec()),
            call("make-variable-buffer-local", vec![quote(name.clone())]),
        ])),
        ("defgroup" | "defcustom", [value, doc, options @ ..]) => {
            let (options, extra) = options.as_chunks::<2>();
            if !extra.is_empty() { return Err(format!("invalid {head}")); }
            if head == "defgroup" {
                group(name, value, doc, options)
            } else {
                custom(&args[..3], options)
            }
        }
        ("defvar-keymap", _) => keymap(name, rest, object_chars),
        _ => Err(format!("invalid {head}")),
    }
}

fn put(name: &Form, key: &str, value: Form) -> Form {
    call("put", vec![quote(name.clone()), quote(sym(key)), value])
}

fn group(name: &Form, members: &Form, doc: &Form, options: &[[Form; 2]]) -> Result<Form> {
    let mut forms = vec![put(name, "group-documentation", doc.clone()), put(name, "custom-group-members", members.clone())];
    for [key, value] in options {
        let key = match key.sym()? {
            ":group" => "custom-group",
            ":prefix" => "custom-prefix",
            ":version" => "custom-version",
            key => key.strip_prefix(':').ok_or("defgroup keyword required")?,
        };
        forms.push(put(name, key, value.clone()));
    }
    forms.push(quote(name.clone()));
    Ok(progn(forms))
}

fn quoted(form: &Form) -> Option<&Form> {
    let Form::List(items) = form else { return None };
    match items.as_slice() {
        [kind, value] if matches!(kind.sym(), Ok("function" | "quote")) => Some(value),
        _ => None,
    }
}

fn custom(def: &[Form], options: &[[Form; 2]]) -> Result<Form> {
    let name = &def[0];
    let mut forms = vec![put(name, "standard-value", quote(Form::List(vec![def[1].clone()])))];
    let init = call("defvar", def.to_vec());
    if options.iter().any(|[key, value]| {
        matches!(key, Form::Sym(s) if s == ":initialize")
            && matches!(quoted(value), Some(Form::Sym(s)) if s == "custom-initialize-delay")
    }) {
        forms.extend(delayed_init(name, &def[2], init));
    } else {
        forms.push(init);
    }
    for [key, value] in options {
        let key = match key.sym()? {
            ":local" => {
                forms.push(custom_locality(name, value.clone()));
                continue;
            }
            ":type" => "custom-type", ":set" => "custom-set", ":get" => "custom-get",
            ":group" => "custom-group", ":initialize" => "custom-initialize",
            ":require" => "custom-require", ":version" => "custom-version",
            ":options" => "custom-options", ":safe" => "safe-local-variable",
            key => key.strip_prefix(':').ok_or("defcustom keyword required")?,
        };
        forms.push(put(name, key, value.clone()));
    }
    forms.push(quote(name.clone()));
    Ok(progn(forms))
}

fn delayed_init(name: &Form, doc: &Form, init: Form) -> [Form; 2] {
    let pending = || sym("custom-delayed-init-variables");
    let declare = call("internal--define-uninitialized-variable", vec![quote(name.clone()), doc.clone()]);
    let add = call("cons", vec![quote(name.clone()), pending()]);
    let queue = progn(vec![declare, call("setq", vec![pending(), add])]);
    [
        call("defvar", vec![pending(), nil()]),
        call("if", vec![call("listp", vec![pending()]), queue, init]),
    ]
}

fn custom_locality(name: &Form, expression: Form) -> Form {
    let value = Form::Generated(expand::generated_id());
    let automatic = call("memq", vec![value.clone(), quote(Form::List(vec![sym("t"), sym("permanent")]))]);
    let permanent = call("memq", vec![value.clone(), quote(Form::List(vec![sym("permanent"), sym("permanent-only")]))]);
    call("let", vec![
        Form::List(vec![Form::List(vec![value, expression])]),
        call("if", vec![automatic, call("make-variable-buffer-local", vec![quote(name.clone())])]),
        call("if", vec![permanent, put(name, "permanent-local", sym("t"))]),
    ])
}

fn keymap(name: &Form, mut args: &[Form], object_chars: impl Fn(&FormObject) -> Option<Vec<u32>>) -> Result<Form> {
    let mut doc = None;
    let mut prompt = nil();
    let mut repeat = false;
    while let [Form::Sym(option), rest @ ..] = args && option.starts_with(':') {
        let (value, tail) = rest.split_first().ok_or("uneven keymap options")?;
        match (option.as_str(), value) {
            (":doc", _) => doc = Some(value.clone()),
            (":name", _) => prompt = value.clone(),
            (":repeat", Form::Sym(s)) if s == "t" || s == "nil" => repeat = s == "t",
            _ => return Err("unsupported defvar-keymap option".into()),
        }
        args = tail;
    }
    let (pairs, extra) = args.as_chunks::<2>();
    if !extra.is_empty() { return Err("uneven keymap definitions".into()); }
    let mut def = vec![name.clone(), keymap_init(prompt, pairs, object_chars)?];
    def.extend(doc);
    let mut forms = vec![call("defvar", def)];
    if repeat {
        for command in pairs.iter().filter_map(|[_, value]| quoted(value)) {
            forms.push(put(command, "repeat-map", quote(name.clone())));
        }
    }
    // GNU returns the final repeat property value when present.
    Ok(progn(forms))
}

fn keymap_init(
    prompt: Form, pairs: &[[Form; 2]], object_chars: impl Fn(&FormObject) -> Option<Vec<u32>>,
) -> Result<Form> {
    let map = Form::Generated(expand::generated_id());
    let binding = Form::List(vec![map.clone(), call("make-sparse-keymap", vec![prompt])]);
    let mut body = vec![Form::List(vec![binding])];
    let mut keys = NameSet::default();
    for [key, command] in pairs {
        // Compare characters as aref reads them. "é" and unibyte "\303\251"
        // share their bytes but not their characters. Let kbd reject nonstrings.
        let chars = match key {
            Form::String(text) => Some(text.chars().map(u32::from).collect()),
            Form::Bytes(bytes) => Some(bytes.iter().copied().map(u32::from).collect()),
            Form::Object(object) => object_chars(object),
            _ => None,
        };
        if let Some(key) = chars && !keys.insert(key) { return Err("duplicate key definition".into()); }
        body.push(call("define-key", vec![map.clone(), call("kbd", vec![key.clone()]), command.clone()]));
    }
    body.push(map);
    Ok(call("let", body))
}
