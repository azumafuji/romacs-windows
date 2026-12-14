//! HTML and XML trees for the editor. The VM converts nodes to Lisp only
//! after parsing, with the same representation for both readers.

mod html;
mod html_entities;
mod xml;

pub use html::parse as parse_html;
pub use xml::{Read, parse_document as parse_xml, read_first_element};

/// One node in document order. XML preserves CDATA boundaries and nodes
/// that map to nil (processing instructions, doctypes and entity references).
#[derive(Debug, PartialEq)]
pub enum Node {
    Element { name: String, attrs: Vec<(String, String)>, children: Vec<Node> },
    Text(String),
    Cdata(String),
    Comment(String),
    Other,
}
