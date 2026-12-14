//! Opening a large book: what an open and its first page read, and what
//! an open waits for. The book is written here: a nested page tree whose
//! page objects lie far apart, as a typeset book's do.

use std::fmt::Write;
use std::path::{Path, PathBuf};
use std::sync::mpsc::channel;
use std::time::Duration;

use romacs_documents::{Engine, Priority, RenderJob};

const WAIT: Duration = Duration::from_secs(30);
/// Bytes between two page objects: more than one read of `MuPDF`'s file
/// stream, so each page object it loads costs a read of its own.
const SPACING: usize = 8192;
const LETTER: (f32, f32) = (612.0, 792.0);
const COVER: (f32, f32) = (500.0, 700.0);

/// A PDF of `pages` pages, `per_node` to a branch of the page tree, page 1
/// `COVER` and the rest `LETTER`, each page object `SPACING` bytes from the
/// next. Its page tree's root claims `claimed` pages.
fn book(pages: usize, per_node: usize, claimed: usize) -> Vec<u8> {
    let nodes = pages.div_ceil(per_node);
    let first_page = 5 + nodes;
    let mut objects = vec![
        "<< /Type /Catalog /Pages 2 0 R >>".to_owned(),
        format!(
            "<< /Type /Pages /Kids [{}] /Count {claimed} >>",
            (0..nodes).map(|node| format!("{} 0 R", 5 + node)).collect::<Vec<_>>().join(" ")
        ),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_owned(),
    ];
    let content = "BT /F1 24 Tf 72 700 Td (A page) Tj ET";
    objects.push(format!("<< /Length {} >>\nstream\n{content}\nendstream", content.len()));
    for node in 0..nodes {
        let kids: Vec<usize> = (node * per_node..((node + 1) * per_node).min(pages)).collect();
        let refs: Vec<String> = kids.iter().map(|page| format!("{} 0 R", first_page + page)).collect();
        objects.push(format!(
            "<< /Type /Pages /Parent 2 0 R /Kids [{}] /Count {} >>",
            refs.join(" "),
            kids.len()
        ));
    }
    for page in 0..pages {
        let (w, h) = if page == 0 { COVER } else { LETTER };
        objects.push(format!(
            "<< /Type /Page /Parent {} 0 R /MediaBox [0 0 {w} {h}] \
             /Resources << /Font << /F1 3 0 R >> >> /Contents 4 0 R >>",
            5 + page / per_node
        ));
    }
    write_pdf(&objects, first_page)
}

/// The objects, numbered from 1, as a PDF; from object `spaced_from` on,
/// each is followed by `SPACING` bytes of comment.
fn write_pdf(objects: &[String], spaced_from: usize) -> Vec<u8> {
    let padding = format!("%{}\n", "x".repeat(SPACING - 2));
    let mut out = String::from("%PDF-1.4\n");
    let mut offsets = Vec::new();
    for (index, object) in objects.iter().enumerate() {
        offsets.push(out.len());
        let _ = write!(out, "{} 0 obj\n{object}\nendobj\n", index + 1);
        if index + 1 >= spaced_from {
            out.push_str(&padding);
        }
    }
    let xref = out.len();
    let _ = write!(out, "xref\n0 {}\n0000000000 65535 f \n", offsets.len() + 1);
    for offset in &offsets {
        let _ = writeln!(out, "{offset:010} 00000 n ");
    }
    let _ = write!(
        out,
        "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n",
        offsets.len() + 1
    );
    out.into_bytes()
}

fn write_book(name: &str, pages: usize) -> PathBuf {
    write_claiming(name, pages, pages)
}

fn write_claiming(name: &str, pages: usize, claimed: usize) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("romacs-documents-{}-{name}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("scratch directory");
    let path = dir.join("book.pdf");
    std::fs::write(&path, book(pages, 20, claimed)).expect("write book");
    path
}

/// Bytes this process has read through `read` and its kin, all threads.
fn bytes_read() -> u64 {
    let io = std::fs::read_to_string("/proc/self/io").expect("/proc/self/io");
    io.lines()
        .find_map(|line| line.strip_prefix("rchar: "))
        .and_then(|n| n.trim().parse().ok())
        .expect("rchar")
}

fn render_first(engine: &Engine, path: &Path) -> u32 {
    let info = engine.open(path, None).expect("open");
    let (sender, receiver) = channel();
    let job = RenderJob { doc: info.id, page: 1, width: 100, rect: None, invert: false, priority: Priority::Visible };
    engine.render(job, Box::new(move |result| sender.send(result.map(|p| p.height)).expect("send")));
    receiver.recv_timeout(WAIT).expect("render calls back").expect("render")
}

/// The first page reads the page tree's first branch, not every page: a
/// handle that maps the whole tree reads each of the book's page objects.
/// Labels, asked first on the one worker's handle, do not map it.
#[test]
fn the_first_page_reads_one_branch_of_a_large_book() {
    let pages = 600;
    let path = write_book("large", pages);
    let engine = Engine::with_workers(1);
    let before = bytes_read();
    let info = engine.open(&path, None).expect("open");
    assert_eq!((info.pages, info.first_page), (600, COVER));
    assert_eq!(engine.labels(info.id).expect("labels").len(), 600);
    assert_eq!(render_first(&engine, &path), 140);
    let read = bytes_read() - before;
    let every_page = (pages * SPACING) as u64;
    assert!(read < every_page / 8, "open and page 1 read {read} bytes; every page object is {every_page}");
    let sizes = engine.page_sizes(info.id).expect("page sizes");
    assert_eq!((sizes.len(), sizes[0], sizes[1], sizes[599]), (600, COVER, LETTER, LETTER));
}

/// An open runs on its caller's thread, so a worker busy with another
/// document's job never holds it up.
#[test]
fn an_open_never_waits_behind_a_busy_worker() {
    let engine = Engine::with_workers(1);
    let held = engine.open(&write_book("held", 3), None).expect("open").id;
    let (started, has_started) = channel();
    let (release, released) = channel::<()>();
    let gate = RenderJob { doc: held, page: 1, width: 10, rect: None, invert: false, priority: Priority::Visible };
    engine.render(gate, Box::new(move |_| {
        started.send(()).expect("started");
        let _ = released.recv_timeout(WAIT);
    }));
    has_started.recv_timeout(WAIT).expect("the gate runs");
    let other = write_book("other", 3);
    let (opened, has_opened) = channel();
    let worker = engine.clone();
    std::thread::spawn(move || opened.send(worker.open(&other, None).map(|info| info.pages)));
    let pages = has_opened.recv_timeout(Duration::from_secs(10));
    release.send(()).expect("release");
    assert_eq!(pages.expect("the open answers while the worker is busy"), Ok(3));
}

/// A page tree whose root claims more pages than it holds opens at the
/// claim, and its page sizes are those of the pages it holds.
#[test]
fn page_sizes_count_the_pages_the_tree_holds() {
    let engine = Engine::with_workers(1);
    let info = engine.open(&write_claiming("claims", 30, 32), None).expect("open");
    assert_eq!(info.pages, 32);
    assert_eq!(engine.page_sizes(info.id).expect("page sizes").len(), 30);
}
