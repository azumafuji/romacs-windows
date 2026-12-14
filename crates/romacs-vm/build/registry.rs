//! Read Rust's primitive declarations for dispatch, help and source navigation.
//! Names must be unique across both `defsubr!` and the legacy table.
use super::{Header, Path, PathBuf, PrimitiveRow, declaration, doc_above, fs, gate_attribute, json_string,
            primitive_docs, primitive_error, source_gate, tokens, write_if_changed};
use std::collections::{BTreeMap, BTreeSet};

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
    let source = path
        .strip_prefix(root)
        .unwrap()
        .to_string_lossy()
        .replace('\\', "/");
    if !module.is_empty() {
        assert!(
            module.chars().enumerate().all(|(i, c)| c == '_'
                || if i == 0 {
                    c.is_alphabetic()
                } else {
                    c.is_alphanumeric()
                }),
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
        lines.push(h.line);
    }
    lines
}

fn write_registry(out: &Path, mods: &Modules<'_>, rows: &[PrimitiveRow], lines: &[usize]) {
    let modules: String = mods
        .iter()
        .map(|(module, (path, gate))| {
            format!(
                "{}#[path = {:?}] pub(crate) mod {module};\n",
                gate_attribute(*gate),
                path.display().to_string()
            )
        })
        .collect();
    let table: String = rows
        .iter()
        .map(|r| {
            let module = if r.module.is_empty() {
                String::new()
            } else {
                format!("{}::", r.module)
            };
            format!("    {}prims::{module}{}::DESC,\n", gate_attribute(r.gate), r.ident)
        })
        .collect();
    let manifest: Vec<_> = rows.iter().filter(|r| r.gate.is_none()).map(|r| format!(
        "{{\"name\":{},\"rust\":{},\"ident\":{},\"gnu\":{},\"effect\":{},\"min\":{},\"max\":{}}}",
        json_string(&r.name), json_string(&format!("{}:{}", r.source, r.line)), json_string(&r.ident), json_string(&r.gnu), json_string(&r.effect), r.arity, r.max.map_or_else(|| json_string("many"), |n| n.to_string()))).collect();
    write_if_changed(&out.join("primitive_docs.rs"), &primitive_docs(rows));
    write_if_changed(&out.join("prims_mods.rs"), &modules);
    write_if_changed(&out.join("generated_prims.rs"), &format!("pub(crate) static GENERATED: &[PrimDesc] = &[\n{table}];\n\
        pub(crate) static LEGACY_SITES: &[u32] = &{lines:?};\n"));
    write_if_changed(&out.join("primitives.json"), &format!("[{}]\n", manifest.join(",\n")));
}
