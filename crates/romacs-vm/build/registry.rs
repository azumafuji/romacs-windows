// Rust source discovery shared by the build and its declaration tests.
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};

#[path = "lex.rs"]
mod lex;
#[path = "header.rs"]
mod header;
#[path = "variables.rs"]
mod variables;

use header::{Header, PrimitiveRow, declaration, identifier};
use lex::{Token, tokens};
pub(crate) use variables::generate_variable_sites;

pub(super) fn rust_files(dir: &Path) -> Vec<PathBuf> {
    fn collect(dir: &Path, files: &mut Vec<PathBuf>) {
        for entry in fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                collect(&path, files);
            } else if path.extension().is_some_and(|ext| ext == "rs") {
                files.push(path);
            }
        }
    }
    let mut files = Vec::new();
    collect(dir, &mut files);
    files.sort();
    files
}

fn primitive_error(path: &Path, line: usize, message: &str) -> ! {
    panic!("{}:{line}: primitive registry: {message}", path.display())
}

/// The docstring of the primitive whose defsubr! is at 1-based LINE of
/// LINES: the run of `//` comment lines directly above it, each less its
/// `//` and the one space after, joined by newlines. `///` and `//!` lines
/// end the run, as does a line that is no comment. None without one, or
/// when the run holds no text: `documentation` would show nothing.
fn doc_above(lines: &[&str], line: usize) -> Option<String> {
    let comment = |text: &str| {
        let text = text.trim_start();
        (text.starts_with("//") && !text.starts_with("///") && !text.starts_with("//!"))
            .then(|| text[2..].strip_prefix(' ').unwrap_or(&text[2..]).trim_end().to_owned())
    };
    let mut doc: Vec<String> = lines[..line - 1].iter().rev().map_while(|l| comment(l)).collect();
    doc.reverse();
    doc.iter().any(|line| !line.is_empty()).then(|| doc.join("\n"))
}

// Rust Debug string escaping isn't JSON escaping (e.g. \u{7f}).
fn json_string(value: &str) -> String {
    let mut out = String::from("\"");
    for c in value.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            c if c <= '\u{1f}' => { let _ = write!(out, "\\u{:04x}", u32::from(c)); }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

fn source_path(root: &Path, path: &Path) -> String {
    path.strip_prefix(root).unwrap().to_string_lossy().replace('\\', "/")
}

/// The cfg a source is compiled under, or None for a shipped one:
/// test sources under the crate's own unit tests, `*_test_hooks.rs` under
/// the `test-hooks` feature, which every test target of the crate enables
/// (its worker binaries too). Neither enters the shipped manifest.
fn source_gate(source: &str) -> Option<&'static str> {
    if source.contains("/tests/") || source.ends_with("/tests.rs")
        || source.ends_with("_test.rs") || source.ends_with("_tests.rs") {
        Some("test")
    } else if source.ends_with("_test_hooks.rs") {
        Some("feature = \"test-hooks\"")
    } else {
        None
    }
}
/// The attribute text that compiles an item under GATE.
fn gate_attribute(gate: Option<&str>) -> String {
    gate.map_or_else(String::new, |gate| format!("#[cfg({gate})] "))
}

/// `primitive_docs.rs` for ROWS: each docstring by name, sorted. A gated
/// primitive's row is under its gate, as its registration is: no build
/// without the primitive carries its name or docstring.
fn primitive_docs(rows: &[PrimitiveRow]) -> String {
    let mut docs: Vec<(&str, &str, Option<&str>)> = rows.iter()
        .filter_map(|r| r.doc.as_deref().map(|doc| (r.name.as_str(), doc, r.gate))).collect();
    docs.sort_unstable();
    let mut entries = String::new();
    for (name, doc, gate) in docs {
        let _ = writeln!(entries, "    {}({name:?}, {doc:?}),", gate_attribute(gate));
    }
    format!("/// Each Romacs primitive's docstring by name, sorted (build/registry.rs `doc_above`).\n\
             pub(crate) const PRIMITIVE_DOCS: &[(&str, &str)] = &[\n{entries}];\n")
}

fn write_if_changed(path: &Path, content: &str) {
    if fs::read(path).ok().as_deref() != Some(content.as_bytes()) { fs::write(path, content).unwrap(); }
}

type Modules<'a> = BTreeMap<String, (&'a Path, Option<&'static str>)>;

pub(super) fn generate_primitives(root: &Path, out: &Path, files: &[PathBuf]) {
    let dir = root.join("src/prims");
    let mut mods = Modules::new();
    let mut rows = Vec::new();
    for path in files.iter().filter(|path| path.starts_with(&dir)) {
        let (module, source) = register_module(root, &dir, path, &mut mods);
        read_declarations(path, &module, &source, &mut rows);
    }
    rows.sort_by(|a, b| a.gate.cmp(&b.gate).then_with(|| a.name.cmp(&b.name)));
    let mut names = unique_names(&rows);
    let lines = legacy_sites(&root.join("src/legacy_prim/registry.rs"), &mut names);
    write_registry(out, &mods, &rows, &lines);
}

fn register_module<'a>(root: &Path, dir: &Path, path: &'a Path, mods: &mut Modules<'a>) -> (String, String) {
    let relative = path.strip_prefix(dir).unwrap();
    // Nested domain files are independent generated modules; the root
    // mod.rs is already included by prim.rs and needs no module declaration.
    let module = if relative == Path::new("mod.rs") {
        String::new()
    } else {
        relative
            .with_extension("")
            .components()
            .map(|c| c.as_os_str().to_str().unwrap().to_owned())
            .collect::<Vec<_>>()
            .join("__")
    };
    let source = source_path(root, path);
    if !module.is_empty() {
        assert!(
            identifier(&module),
            "invalid primitive module name: {}",
            path.display()
        );
        assert!(
            mods.insert(module.clone(), (path, source_gate(&source)))
                .is_none(),
            "duplicate primitive module {module}"
        );
    }
    (module, source)
}

fn read_declarations(path: &Path, module: &str, source: &str, rows: &mut Vec<PrimitiveRow>) {
    let text = fs::read_to_string(path).unwrap();
    let lines: Vec<&str> = text.lines().collect();
    let ts = tokens(path, &text);
    for (i, token) in ts.iter().enumerate() {
        if token.text == "static"
            || (token.text == "thread_local" && ts.get(i + 1).is_some_and(|t| t.text == "!"))
        {
            primitive_error(
                path,
                token.line,
                "static and thread_local! are forbidden under src/prims",
            );
        }
        if token.text == "defsubr" && ts.get(i + 1).is_some_and(|t| t.text == "!") {
            let mut row = declaration(path, &ts, i, module, source);
            // A primitive Romacs adds has no record in GNU's DOC: the
            // comment above its defsubr! is its docstring, and one
            // without that comment is refused here.
            if row.gnu.starts_with("romacs:") {
                row.doc = doc_above(&lines, token.line);
                if row.doc.is_none() {
                    primitive_error(path, token.line, &format!(
                        "{} is a Romacs primitive with no docstring: write what it takes and returns in a \
                         `//` comment directly above its defsubr!", row.name));
                }
            }
            rows.push(row);
        }
    }
}

fn unique_names(rows: &[PrimitiveRow]) -> BTreeSet<String> {
    let mut rust_names = BTreeSet::new();
    let mut names = BTreeSet::new();
    for row in rows {
        assert!(
            names.insert(row.name.clone()),
            "primitive {} declared twice",
            row.name
        );
        assert!(
            rust_names.insert((&row.module, &row.ident)),
            "primitive Rust identifier {} declared twice in {}",
            row.ident,
            row.source
        );
    }
    names
}

/// Read the same `legacy!` declaration the enum expands from. A row's
/// ordinal indexes its line, just as it indexes the primitive table.
fn legacy_sites(path: &Path, names: &mut BTreeSet<String>) -> Vec<usize> {
    let source = fs::read_to_string(path).unwrap();
    let ts = tokens(path, &source);
    let mut declarations = ts.windows(2).enumerate()
        .filter(|(_, w)| w[0].text == "legacy" && w[1].text == "!");
    let Some((start, _)) = declarations.next() else {
        primitive_error(path, 1, "missing legacy! declaration")
    };
    if let Some((_, w)) = declarations.next() {
        primitive_error(path, w[0].line, "more than one legacy! declaration");
    }
    let mut h = Header { tokens: &ts, pos: start + 2, path, line: ts[start].line };
    h.expect("{");
    let mut lines = Vec::new();
    while h.peek() != "}" {
        h.line = ts.get(h.pos).map_or_else(|| h.fail("unclosed legacy! declaration"), |t| t.line);
        h.ident();
        h.expect("=");
        let name = h.string();
        if !names.insert(name.clone()) {
            h.fail(&format!("primitive {name} declared twice (legacy collision)"));
        }
        h.expect(",");
        h.group(); // (minimum, maximum), type-checked by the registry macro.
        h.expect(";");
        lines.push(h.line);
    }
    lines
}

fn write_registry(out: &Path, mods: &Modules<'_>, rows: &[PrimitiveRow], lines: &[usize]) {
    let mut modules = String::new();
    for (module, (path, gate)) in mods {
        let _ = writeln!(modules, "{}#[path = {:?}] pub(crate) mod {module};",
                         gate_attribute(*gate), path.display().to_string());
    }
    let mut table = String::from("pub(crate) static GENERATED: &[PrimDesc] = &[\n");
    for r in rows {
        let _ = write!(table, "    {}prims::", gate_attribute(r.gate));
        if !r.module.is_empty() { let _ = write!(table, "{}::", r.module); }
        let _ = writeln!(table, "{}::DESC,", r.ident);
    }
    let _ = writeln!(table, "];\npub(crate) static LEGACY_SITES: &[u32] = &{lines:?};");
    write_if_changed(&out.join("primitive_docs.rs"), &primitive_docs(rows));
    write_if_changed(&out.join("prims_mods.rs"), &modules);
    write_if_changed(&out.join("generated_prims.rs"), &table);
    write_if_changed(&out.join("primitives.json"), &manifest(rows));
}

fn manifest(rows: &[PrimitiveRow]) -> String {
    let mut out = String::from("[");
    for r in rows.iter().filter(|r| r.gate.is_none()) {
        if out.len() > 1 { out.push_str(",\n"); }
        let _ = write!(out,
            "{{\"name\":{},\"rust\":{},\"ident\":{},\"gnu\":{},\"effect\":{},\"min\":{},\"max\":{}}}",
            json_string(&r.name), json_string(&format!("{}:{}", r.source, r.line)),
            json_string(&r.ident), json_string(&r.gnu), json_string(&r.effect), r.arity,
            r.max.map_or_else(|| json_string("many"), |n| n.to_string()));
    }
    out.push_str("]\n");
    out
}

#[cfg(test)]
#[path = "attribution_tests.rs"]
mod attribution_tests;
