//! XML and XHTML documents.
#![no_main]
use libfuzzer_sys::fuzz_target;
use std::{cell::RefCell, rc::Rc};
use wega_dom::Document;
use wega_html::{HtmlDiagnostic, ParseReport, parse_xml};

const LIMIT: usize = 5_000;
struct Quiet;
impl ParseReport for Quiet {
    fn warning(&self, _: HtmlDiagnostic<'_>) {}
}

fuzz_target!(|data: &[u8]| {
    let Ok(text) = std::str::from_utf8(data) else {
        return;
    };
    let document = Rc::new(RefCell::new(Document::new(
        url::Url::parse("https://page.test/a.xhtml").unwrap(),
    )));
    if let Ok(created) = parse_xml(document, text, LIMIT, Quiet) {
        assert!(created <= LIMIT);
    }
});
