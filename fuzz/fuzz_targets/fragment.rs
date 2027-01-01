//! innerHTML: the first byte picks the context element.
#![no_main]
use libfuzzer_sys::fuzz_target;
use std::{cell::RefCell, rc::Rc};
use wega_dom::{Document, DocumentView, NodeView};
use wega_html::{HtmlDiagnostic, ParseReport, Parser, Step, parse_fragment};

struct Quiet;
impl ParseReport for Quiet {
    fn warning(&self, _: HtmlDiagnostic<'_>) {}
}
const CONTEXTS: &str = "<div id=c0></div><table id=c1><tbody id=c2><tr id=c3></table>\
<select id=c4></select><textarea id=c5></textarea><svg id=c6><title id=c7></title></svg>\
<template id=c8></template><style id=c9></style>";

fuzz_target!(|data: &[u8]| {
    let Some((context, html)) = data.split_first() else {
        return;
    };
    let Ok(html) = std::str::from_utf8(html) else {
        return;
    };
    let document = Rc::new(RefCell::new(Document::new(
        url::Url::parse("https://page.test/").unwrap(),
    )));
    let mut parser = Parser::new(document.clone(), CONTEXTS, 100, Quiet);
    while !matches!(parser.step(), Step::Finished) {}
    drop(parser);
    let mut document = document.borrow_mut();
    let context = document.element_by_id(&format!("c{}", context % 10)).unwrap();
    let before = document.node(context).unwrap().children().len();
    if parse_fragment(&mut *document, context, 2_000, html, &Quiet).is_err() {
        let after = document.node(context).unwrap().children().len();
        assert_eq!(before, after, "an overflowing fragment left nodes behind");
    }
});
