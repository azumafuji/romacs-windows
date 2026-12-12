//! Document primitives (lisp/documents/documents.el): view requests sent to
//! the display, and questions asked of the document engine
//! (`crate::document_host`). Lisp's values are checked and turned into the
//! protocol's here; answers come back as plain lists.
use super::{Fault, Leaf, Value};
use crate::prim::{Next, Out, Step};
use crate::quit::{Quit, WaitRecord};
use romacs_display_protocol::document::{DocumentAnswer, DocumentChange, DocumentFit, DocumentMark, DocumentQuery, LinkTarget, PageRect};

type R<T> = std::result::Result<T, Fault>;

fn error(message: impl Into<String>) -> Fault {
    Fault::Error(message.into())
}

/// The most marks one request carries.
const MAX_MARKS: usize = 4096;

fn parse_natural(value: Value) -> R<u32> {
    value.integer_value().and_then(|n| u32::try_from(n).ok()).ok_or_else(|| Fault::Wrong("natnump", value))
}

impl Leaf<'_> {
    fn doc_number(&self, value: Value) -> R<f32> {
        #[expect(clippy::cast_precision_loss, clippy::cast_possible_truncation, reason = "a view's numbers are small")]
        let number = value.integer_value().map(|n| n as f32).map_or_else(|| self.float_value(value).map(|x| x as f32), Ok);
        number.ok().filter(|x| x.is_finite()).ok_or_else(|| Fault::Wrong("numberp", value))
    }

    fn doc_items(&self, value: Value, max: usize) -> R<Vec<Value>> {
        let items = self.vm.list_values(value).map_err(|_| Fault::Wrong("listp", value))?;
        if items.len() > max { return Err(error(format!("At most {max} items"))); }
        Ok(items)
    }

    fn doc_numbers<const N: usize>(&self, value: Value) -> R<[f32; N]> {
        let items = self.doc_items(value, N)?;
        let numbers = items.iter().map(|&v| self.doc_number(v)).collect::<R<Vec<_>>>()?;
        numbers.try_into().map_err(|_| error(format!("Expected {N} numbers")))
    }

    /// `romacs-document--create` PATH PASSWORD WIDTH HEIGHT: a new view's
    /// surface id. The document opens asynchronously: the outcome comes
    /// back as its `ready' or `failed' event.
    pub(crate) fn document_create(&mut self, path: Value, password: Value, width: Value, height: Value) -> Out {
        let path = std::path::PathBuf::from(self.string_text(path)?);
        let password = if password == Value::NIL { None } else { Some(self.string_text(password)?) };
        let size = (parse_natural(width)?.max(1), parse_natural(height)?.max(1));
        let id = self.vm.with_display(|display| {
            if !display.open { return Err(error("Documents are shown on a graphical display")); }
            let id = display.surfaces.allocate();
            display.host.create_document(id, crate::DocumentCreate { path, password, size }).map_err(error)?;
            display.surfaces.insert(id, 0);
            Ok(id)
        }).unwrap_or_else(|| Err(error("Documents are shown on a graphical display")))?;
        Value::integer(i64::from(id)).map_err(Fault::Error)
    }

    /// Send CHANGE to the live view ID.
    pub(crate) fn document_update(&mut self, id: Value, change: DocumentChange) -> Out {
        let id = parse_natural(id)?;
        self.vm.ui_ref(|ui| ui.display.as_ref().and_then(|d| d.surfaces.meshes(id))).flatten()
            .ok_or_else(|| error("Document view is destroyed"))?;
        self.vm.with_window_system_host(|host| host.update_document(id, change).map_err(error))
            .ok_or_else(|| error("Documents are shown on a graphical display"))??;
        Ok(Value::NIL)
    }

    pub(crate) fn document_scroll(&mut self, id: Value, lines: Value, pages: Value) -> Out {
        let change = DocumentChange::Scroll { lines: self.doc_number(lines)?, pages: self.doc_number(pages)? };
        self.document_update(id, change)
    }

    pub(crate) fn document_goto(&mut self, id: Value, page: Value, y: Value, center: Value) -> Out {
        let y = if y == Value::NIL { None } else { Some(self.doc_number(y)?) };
        let change = DocumentChange::Goto { page: parse_natural(page)?.max(1), y, center: center != Value::NIL };
        self.document_update(id, change)
    }

    pub(crate) fn document_fit(&mut self, id: Value, fit: Value) -> Out {
        let fit = match self.symbol_name(fit).ok().as_deref() {
            Some("width") => DocumentFit::Width,
            Some("page") => DocumentFit::Page,
            _ => DocumentFit::Scale(self.doc_number(fit)?),
        };
        self.document_update(id, DocumentChange::Fit(fit))
    }

    pub(crate) fn document_zoom(&mut self, id: Value, factor: Value) -> Out {
        let factor = self.doc_number(factor)?;
        if factor <= 0.0 { return Err(Fault::Wrong("plusp", Value::NIL)); }
        self.document_update(id, DocumentChange::Zoom(factor))
    }

    /// MARKS: a list of (PAGE (X0 Y0 X1 Y1) (R G B A)).
    pub(crate) fn document_marks(&mut self, id: Value, marks: Value) -> Out {
        let marks = self.doc_items(marks, MAX_MARKS)?.into_iter().map(|mark| {
            match self.doc_items(mark, 3)?[..] {
                [page, rect, color] => Ok(DocumentMark { page: parse_natural(page)?.max(1), rect: self.doc_numbers(rect)?, color: self.doc_numbers(color)? }),
                _ => Err(error("A mark is (PAGE (X0 Y0 X1 Y1) (R G B A))")),
            }
        }).collect::<R<Vec<_>>>()?;
        self.document_update(id, DocumentChange::Marks(marks))
    }

    pub(crate) fn document_resize(&mut self, id: Value, width: Value, height: Value) -> Out {
        let change = DocumentChange::Resize { width: parse_natural(width)?.max(1), height: parse_natural(height)?.max(1) };
        self.document_update(id, change)
    }

    pub(crate) fn document_background(&mut self, id: Value, color: Value) -> Out {
        let color = self.doc_numbers(color)?;
        self.document_update(id, DocumentChange::Background(color))
    }

    /// `romacs-document-query` PATH PASSWORD QUERY: the question, open
    /// included, answered on a document worker (`document_host::start`)
    /// while the turn parks on its ticket (`Step::Park`), so other turns
    /// run meanwhile; where the engine may not park, the same wait is made
    /// in place. An isolate worker, which must hold no thread and is off
    /// the main VM already, asks in place.
    pub(crate) fn document_query(&mut self, path: Value, password: Value, query: Value) -> Next {
        let path = self.string_text(path)?;
        let password = if password == Value::NIL { None } else { Some(self.string_text(password)?) };
        let query = self.doc_query(query)?;
        if self.vm.isolate_has_parent() {
            return self.document_query_in_place(&path, password.as_deref(), query).map(Step::Done);
        }
        let ticket = crate::document_host::start(path, password, query).map_err(|err| self.document_host_fault(err))?;
        let id = self.vm.owner_turns.documents.keep(ticket);
        self.document_round(id)
    }

    /// The query asked on this thread, as an isolate worker asks it.
    fn document_query_in_place(&mut self, path: &str, password: Option<&str>, query: DocumentQuery) -> Out {
        let answer = self.quittable(|cx| {
            let stop = cx.native_stop();
            match crate::document_host::query(path, password, query.clone(), &|| stop.due()) {
                Ok(answer) => Ok(answer),
                Err(crate::document_host::DocumentHostError::Cancelled) => {
                    cx.native_poll()?;
                    crate::document_host::query(path, password, query, &|| false).map_err(|err| cx.document_host_fault(err))
                }
                Err(err) => Err(cx.document_host_fault(err)),
            }
        })?;
        Ok(self.doc_answer(answer))
    }

    /// A round of the wait for query ID: a quit taken gives it up, an
    /// answer in ends it, else a park on its ticket.
    fn document_round(&mut self, id: u64) -> Next {
        let active = match self.document_look() {
            Ok(active) => active,
            Err(fault) => {
                self.vm.owner_turns.documents.give_up(id);
                return Err(fault);
            }
        };
        if let Some(answer) = self.vm.owner_turns.documents.answer(id) {
            return answer.map(|answer| Step::Done(self.doc_answer(answer))).map_err(|err| self.document_host_fault(err));
        }
        let Some(fd) = self.vm.owner_turns.documents.fd(id) else {
            return Err(error("Document query lost its ticket"));
        };
        let quit = if active { Quit::Due } else { Quit::Never };
        let id_value = Value::integer(i64::try_from(id).map_err(|_| error("Document query ids exhausted"))?).map_err(Fault::Error)?;
        let saved = self.step_vec(&[id_value]);
        let wait = WaitRecord::child(vec![(fd, libc::POLLIN)], None, quit, active).at("document");
        Ok(Step::Park { wait: Box::new(wait), then: document_polled, saved })
    }

    /// The wait's look at its quit before it parks, as call-process's
    /// (`native_poll_child`): a stopping session, a C-g, a forced quit or
    /// a debug event, the call's budget spent. Ok(whether a press ends the
    /// wait): wherever a quit can be taken, `inhibit-quit` or not, since a
    /// press it holds is taken into `quit-flag` at the next look and wakes
    /// no further wait, while a forced quit or debug event still must.
    fn document_look(&mut self) -> R<bool> {
        let vm = &mut *self.vm;
        let outer = std::mem::replace(&mut vm.mutator.native_quit, true);
        let (quit, _) = vm.native_poll_child();
        let active = vm.native_quit_reached();
        vm.mutator.native_quit = outer;
        quit.map_or(Ok(active), Err)
    }

    fn document_host_fault(&mut self, err: crate::document_host::DocumentHostError) -> Fault {
        let message = match err {
            crate::document_host::DocumentHostError::Cancelled => "Document query cancelled".to_owned(),
            crate::document_host::DocumentHostError::Failed(msg) => msg,
        };
        let condition = self.intern("document-error");
        let data = self.make_string(message.clone().into_bytes(), !message.is_ascii());
        Fault::Signal(condition, self.cons(data, Value::NIL))
    }

    fn doc_query(&self, query: Value) -> R<DocumentQuery> {
        let items = self.doc_items(query, 7)?;
        let head = items.first().map(|&h| self.symbol_name(h)).transpose()?.unwrap_or_default();
        let n = |i: usize| items.get(i).copied().ok_or_else(|| error("Too few arguments in a document query"));
        Ok(match head.as_str() {
            "info" => DocumentQuery::Info,
            "labels" => DocumentQuery::Labels,
            "outline" => DocumentQuery::Outline,
            "text" => DocumentQuery::Text { page: parse_natural(n(1)?)? },
            "links" => DocumentQuery::Links { page: parse_natural(n(1)?)? },
            "search" => DocumentQuery::Search { first: parse_natural(n(1)?)?, last: parse_natural(n(2)?)?, text: self.string_text(n(3)?)? },
            "select" => DocumentQuery::Select {
                page: parse_natural(n(1)?)?,
                from: (self.doc_number(n(2)?)?, self.doc_number(n(3)?)?),
                to: (self.doc_number(n(4)?)?, self.doc_number(n(5)?)?),
            },
            "picture" => DocumentQuery::Picture {
                page: parse_natural(n(1)?)?, width: parse_natural(n(2)?)?, file: self.string_text(n(3)?)?.into(), rect: self.doc_area(items.get(4))?,
            },
            "words" => DocumentQuery::Words { page: parse_natural(n(1)?)?, rect: self.doc_area(items.get(2))? },
            _ => return Err(error("A document query is (info), (labels), (outline), (text PAGE), (links PAGE), (search FIRST LAST TEXT), (select PAGE X0 Y0 X1 Y1), (picture PAGE WIDTH FILE [RECT]) or (words PAGE [RECT])")),
        })
    }

    /// An optional area of a page: absent or nil for none, else (X0 Y0 X1 Y1).
    fn doc_area(&self, value: Option<&Value>) -> R<Option<PageRect>> {
        match value {
            None => Ok(None),
            Some(&v) if v == Value::NIL => Ok(None),
            Some(&v) => self.doc_numbers(v).map(Some),
        }
    }

    fn doc_string(&mut self, text: &str) -> Value {
        self.make_string(text.as_bytes().to_vec(), !text.is_ascii())
    }

    fn doc_list(&mut self, values: &[Value]) -> Value {
        values.iter().rev().fold(Value::NIL, |tail, &v| self.cons(v, tail))
    }

    fn doc_plist(&mut self, pairs: Vec<(&str, Value)>) -> Value {
        let flat: Vec<Value> = pairs.into_iter().flat_map(|(key, value)| [self.intern(key), value]).collect();
        self.doc_list(&flat)
    }

    fn doc_rect(&mut self, rect: &PageRect) -> Value {
        let numbers: Vec<Value> = rect.iter().map(|&n| self.float(f64::from(n))).collect();
        self.doc_list(&numbers)
    }

    fn doc_optional_string(&mut self, text: Option<&str>) -> Value {
        text.map_or(Value::NIL, |text| self.doc_string(text))
    }

    fn doc_answer(&mut self, answer: DocumentAnswer) -> Value {
        let natural = doc_natural;
        match answer {
            DocumentAnswer::Info { pages, title } => {
                let title = self.doc_optional_string(title.as_deref());
                self.doc_plist(vec![(":pages", natural(pages)), (":title", title)])
            }
            DocumentAnswer::Labels(labels) => {
                let labels: Vec<Value> = labels.iter().map(|l| self.doc_optional_string(l.as_deref())).collect();
                self.doc_list(&labels)
            }
            DocumentAnswer::Outline(headings) => {
                let headings: Vec<Value> = headings.iter().map(|(level, title, page)| {
                    let title = self.doc_string(title);
                    self.doc_plist(vec![(":level", natural(*level)), (":title", title), (":page", page.map_or(Value::NIL, natural))])
                }).collect();
                self.doc_list(&headings)
            }
            DocumentAnswer::Text(text) => self.doc_string(&text),
            DocumentAnswer::Links(links) => {
                let links: Vec<Value> = links.iter().map(|(rect, target)| self.doc_link(rect, target)).collect();
                self.doc_list(&links)
            }
            DocumentAnswer::Hits(hits) => self.doc_hits(&hits),
            DocumentAnswer::Selection { text, rects } => {
                let text = self.doc_string(&text);
                let rects: Vec<Value> = rects.iter().map(|r| self.doc_rect(r)).collect();
                let rects = self.doc_list(&rects);
                self.doc_plist(vec![(":text", text), (":rects", rects)])
            }
            DocumentAnswer::Picture { width, height, area } => {
                let area = self.doc_rect(&area);
                self.doc_plist(vec![(":width", natural(width)), (":height", natural(height)), (":area", area)])
            }
            DocumentAnswer::Words { words, lines } => {
                let (words, lines) = (self.doc_texts(&words), self.doc_texts(&lines));
                self.doc_plist(vec![(":words", words), (":lines", lines)])
            }
        }
    }

    /// HITS as (PAGE RECT HIT) per box, HIT counting the answer's hits from 0.
    fn doc_hits(&mut self, hits: &[(u32, Vec<PageRect>)]) -> Value {
        let mut boxes = Vec::new();
        for (hit, (page, rects)) in (0u32..).zip(hits) {
            for rect in rects {
                let rect = self.doc_rect(rect);
                boxes.push(self.doc_list(&[doc_natural(*page), rect, doc_natural(hit)]));
            }
        }
        self.doc_list(&boxes)
    }

    /// TEXTS as (TEXT RECT) each.
    fn doc_texts(&mut self, texts: &[(String, PageRect)]) -> Value {
        let texts: Vec<Value> = texts.iter().map(|(text, rect)| {
            let (text, rect) = (self.doc_string(text), self.doc_rect(rect));
            self.doc_list(&[text, rect])
        }).collect();
        self.doc_list(&texts)
    }

    fn doc_link(&mut self, rect: &PageRect, target: &LinkTarget) -> Value {
        let rect = self.doc_rect(rect);
        let tail = match target {
            LinkTarget::Page { page, y } => {
                let y = y.map_or(Value::NIL, |y| self.float(f64::from(y)));
                self.doc_plist(vec![(":page", doc_natural(*page)), (":y", y)])
            }
            LinkTarget::Uri(uri) => { let uri = self.doc_string(uri); self.doc_plist(vec![(":uri", uri)]) }
        };
        self.cons(rect, tail)
    }
}

/// Query ID's park woke: its answer is in, a press woke it, or the wait
/// failed.
fn document_polled(cx: &mut Leaf<'_>, woke: Value, saved: &[Value]) -> Next {
    let id = saved[0].integer_value().and_then(|n| u64::try_from(n).ok()).ok_or_else(|| error("Document query lost its ticket"))?;
    if let Err(errno) = crate::park::woke_events(cx, woke) {
        cx.vm.owner_turns.documents.give_up(id);
        return Err(cx.file_errno("Waiting for the document engine", &std::io::Error::from_raw_os_error(errno)));
    }
    cx.document_round(id)
}

fn doc_natural(n: u32) -> Value {
    // Every u32 fits in a 62-bit fixnum.
    Value::fixnum(i64::from(n)).unwrap_or(Value::NIL)
}
