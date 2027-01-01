//! Whole HTML documents. Text after a 0x01 byte is written by the next script that closes.
#![no_main]
use libfuzzer_sys::fuzz_target;
use std::{cell::RefCell, rc::Rc};
use wega_dom::{Document, DocumentView, NodeView};
use wega_html::{HtmlDiagnostic, ParseReport, Parser, Step};

const LIMIT: usize = 5_000;
struct Quiet;
impl ParseReport for Quiet {
    fn warning(&self, _: HtmlDiagnostic<'_>) {}
}

fuzz_target!(|data: &[u8]| {
    let Ok(text) = std::str::from_utf8(data) else {
        return;
    };
    let mut parts = text.split('\u{1}');
    let document = Rc::new(RefCell::new(Document::new(
        url::Url::parse("https://page.test/").unwrap(),
    )));
    let html = parts.next().unwrap_or_default();
    let mut parser = Parser::new(document.clone(), html, LIMIT, Quiet);
    let finished = loop {
        match parser.step() {
            Step::Script(script) => {
                assert!(document.borrow().node(script).is_some());
                if let Some(written) = parts.next() {
                    parser.write(written);
                }
            }
            Step::Overflow => break false,
            Step::Finished => break true,
        }
    };
    assert!(parser.is_finished());
    // Every child names its parent, and the tree has no cycles.
    let document = document.borrow();
    let mut stack = vec![document.root()];
    let mut seen = 0;
    while let Some(key) = stack.pop() {
        seen += 1;
        assert!(seen <= 2 * LIMIT, "more nodes than the budget, or a cycle");
        for child in document.node(key).unwrap().children() {
            assert_eq!(document.node(child).unwrap().parent(), Some(key));
            stack.push(child);
        }
    }
    assert!(!finished || parser.created() <= LIMIT);
});
