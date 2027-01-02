//! Elements are found by `id` and `name` through an index; a search of the tree must agree.
use html5ever::{QualName, ns};
use wega_dom::{
    Document, DocumentMutation, DocumentView, Mutator, NewAttribute, NodeKey, NodeView, preorder,
};

const NAMES: [&str; 4] = ["a", "b", "c", ""];

fn attribute(local: &str) -> QualName {
    QualName::new(None, ns!(), local.into())
}
fn check(d: &Document) {
    for name in NAMES {
        let having = |local: &'static str| {
            let all = preorder(d, d.root());
            all.filter(move |k| d.node(*k).unwrap().attr(local) == Some(name))
        };
        assert_eq!(d.element_by_id(name), having("id").next(), "#{name:?}");
        let ids: Vec<_> = having("id").collect();
        let names: Vec<_> = having("name").collect();
        let either = preorder(d, d.root()).filter(|k| ids.contains(k) || names.contains(k));
        assert_eq!(
            d.elements_named(name),
            either.collect::<Vec<_>>(),
            "{name:?}"
        );
    }
}

#[test]
fn the_index_agrees_with_a_search_after_any_change() {
    let mut d = Document::new(url::Url::parse("https://wega.test/").unwrap());
    let root = d.root();
    let mut nodes: Vec<NodeKey> = Vec::new();
    // A fixed sequence of pseudo-random numbers (xorshift).
    let mut state = 0x2545_f491_4f6c_dd1d_u64;
    let mut random = |below: usize| {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        (state % below.max(1) as u64) as usize
    };
    for _ in 0..4_000 {
        nodes.retain(|k| d.node(*k).is_some());
        let some = nodes.get(random(nodes.len())).copied().unwrap_or(root);
        let parent = nodes.get(random(nodes.len() + 1)).copied().unwrap_or(root);
        let local = ["id", "name"][random(2)];
        let value = NAMES[random(NAMES.len())];
        let (action, full) = (random(9), nodes.len() > 40);
        let mut m = d.mutate();
        // Changes that the tree does not allow are refused; that must not matter either.
        match action {
            0 | 1 if !full => {
                let name = QualName::new(None, ns!(html), "i".into());
                let given = [(attribute(local), value)].map(|(name, value)| NewAttribute {
                    name,
                    value: value.into(),
                });
                nodes.push(m.create_element(name, given));
            }
            0..=3 => drop(m.append_children(parent, &[some])),
            4 => drop(m.set_attribute(some, attribute(local), value)),
            5 => drop(m.clear_attribute(some, attribute(local))),
            6 => drop(m.remove(some)),
            7 if full => drop(m.remove_and_drop(some)),
            _ if !full && some != root => nodes.push(m.clone_node(some, true).unwrap()),
            _ => {}
        }
        check(&d);
    }
}
