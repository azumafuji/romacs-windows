//! Generate the X11 color-name database (`etc/rgb.txt`) into the crate.
//!
//! GNU resolves a color *name* through the frame terminal's `defined_color_hook`,
//! and every platform implementation of that hook answers from the same X11R6
//! `rgb.txt` data: the X server's copy of it under X (`XParseColor`,
//! src/xterm.c:9329), and `etc/rgb.txt` itself through `x-load-color-file`
//! (src/xfaces.c:7251) on NS, W32 and Android. The evaluator's face and
//! `color-values` paths and the image decoders that resolve names (XPM `c` keys)
//! therefore have to answer from ONE table -- two copies in two crates can
//! disagree, which is why such a value lives in `romacs-display-protocol`,
//! and it is what made XPM render `gray14` black (issue #545).
//!
//! Reading the file at compile time (rather than at startup) keeps the table
//! that ships identical to the `etc/rgb.txt` GNU ships, with no runtime I/O and
//! no second copy to drift.

use std::collections::BTreeMap;
use std::fs;
use std::io::{self, Write};
use std::path::PathBuf;

type Rgb = (u8, u8, u8);

// Count original entries, not their aliases. A short table loses XPM colors (#545).
const EXPECTED_ENTRIES: usize = 700;

fn main() -> io::Result<()> {
    println!("cargo:rerun-if-env-changed=CARGO_WORKSPACE_DIR");
    let workspace = PathBuf::from(
        std::env::var_os("CARGO_WORKSPACE_DIR")
            .expect("the workspace .cargo/config.toml must set CARGO_WORKSPACE_DIR"),
    );
    let rgb_path = workspace.join("etc/rgb.txt");
    println!("cargo:rerun-if-changed={}", rgb_path.display());
    let content = fs::read_to_string(&rgb_path).unwrap_or_else(|error| {
        panic!(
            "cannot read the X11 color database {}: {error}",
            rgb_path.display()
        )
    });
    let (names, colors) = database(&content);
    if names.len() < EXPECTED_ENTRIES {
        println!(
            "cargo:warning=the X11 color table has only {} entries (expected at least \
             {EXPECTED_ENTRIES}) from {}",
            names.len(),
            rgb_path.display()
        );
    }

    let out_dir = PathBuf::from(std::env::var_os("OUT_DIR").expect("OUT_DIR"));
    let mut out = io::BufWriter::new(fs::File::create(out_dir.join("x11_colors.rs"))?);
    write_colors(&mut out, &names, colors)?;
    out.flush()
}

fn write_colors(
    out: &mut impl Write,
    names: &[String],
    colors: BTreeMap<String, Rgb>,
) -> io::Result<()> {
    // All spellings that resolve to the same color share a match arm.
    let mut aliases: BTreeMap<Rgb, Vec<String>> = BTreeMap::new();
    for (name, rgb) in colors {
        aliases.entry(rgb).or_default().push(format!("{name:?}"));
    }
    writeln!(
        out,
        "/// Every name in file order, as `etc/rgb.txt` spells it."
    )?;
    writeln!(out, "pub const X11_COLOR_NAMES: &[&str] = &{names:?};")?;
    writeln!(out, "fn named_rgb(name: &str) -> Option<(u8, u8, u8)> {{")?;
    writeln!(out, "    match name {{")?;
    for (rgb, keys) in aliases {
        writeln!(out, "        {} => Some({rgb:?}),", keys.join(" | "))?;
    }
    writeln!(out, "        _ => None,\n    }}\n}}")
}

/// Keep original spellings for Lisp. Lookup also accepts names without spaces.
fn database(content: &str) -> (Vec<String>, BTreeMap<String, Rgb>) {
    let mut names = Vec::new();
    let mut colors = BTreeMap::new();
    for (name, rgb) in content.lines().filter_map(color) {
        // First spelling wins even when spaces collapse to another entry.
        let lower = name.to_lowercase();
        names.push(name);
        colors.entry(lower.replace(' ', "")).or_insert(rgb);
        colors.entry(lower).or_insert(rgb);
    }
    (names, colors)
}

fn color(line: &str) -> Option<(String, Rgb)> {
    let mut fields = line.split_whitespace();
    let rgb = (
        fields.next()?.parse().ok()?,
        fields.next()?.parse().ok()?,
        fields.next()?.parse().ok()?,
    );
    let name = fields.collect::<Vec<_>>().join(" ");
    (!name.is_empty()).then_some((name, rgb))
}
