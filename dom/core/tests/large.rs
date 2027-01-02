//! Changing a tree must not cost more the larger or deeper the tree already is. Each test
//! here takes well under a second when that holds and minutes when it does not.
use html5ever::{QualName, ns};
use std::time::{Duration, Instant};
use wega_dom::{
    Document, DocumentMutation, DocumentView, MutationError, Mutator, NodeKey, NodeView,
};

const COUNT: usize = 20_000;

fn element(m: &mut impl Mutator) -> NodeKey {
    m.create_element(QualName::new(None, ns!(html), "i".into()), [])
}
fn within_limit(work: impl FnOnce(&mut Document)) {
    let mut document = Document::new(url::Url::parse("https://wega.test/").unwrap());
    let start = Instant::now();
    work(&mut document);
    let time = start.elapsed();
    assert!(time < Duration::from_secs(20), "{time:?}");
}
fn children(d: &Document, key: NodeKey) -> Vec<NodeKey> {
    d.node(key).unwrap().children().collect()
}

#[test]
fn deep_trees_grow_from_the_top_and_from_the_bottom() {
    within_limit(|d| {
        let root = d.root();
        let mut m = d.mutate();
        let first = element(&mut m);
        m.append_children(root, &[first]).unwrap();
        let mut parent = first;
        for _ in 0..COUNT {
            let child = element(&mut m);
            m.append_children(parent, &[child]).unwrap();
            parent = child;
        }
        let mut top = element(&mut m);
        for _ in 0..COUNT {
            let wrapper = element(&mut m);
            m.append_children(wrapper, &[top]).unwrap();
            top = wrapper;
        }
        assert!(matches!(
            m.append_children(parent, &[first]),
            Err(MutationError::HierarchyCycle { .. })
        ));
    });
}

#[test]
fn long_lists_grow_and_shrink_at_either_end() {
    // Copying a list is fast, so it takes a longer one to notice.
    let count = 5 * COUNT;
    within_limit(|d| {
        let root = d.root();
        let mut m = d.mutate();
        let keys: Vec<_> = (0..count).map(|_| element(&mut m)).collect();
        let (front, back) = keys.split_at(count / 2);
        for &key in back {
            m.append_children(root, &[key]).unwrap();
        }
        let mut first = back[0];
        for &key in front.iter().rev() {
            m.insert_before(first, &[key]).unwrap();
            first = key;
        }
        for &key in back.iter().rev() {
            m.remove(key).unwrap();
        }
        for &key in &front[..front.len() - 1] {
            m.remove(key).unwrap();
        }
        m.finish();
        assert_eq!(children(d, root), [*front.last().unwrap()]);
    });
}

#[test]
fn many_nodes_move_at_once() {
    within_limit(|d| {
        let root = d.root();
        let fragment = d.create_fragment();
        let mut m = d.mutate();
        let last = element(&mut m);
        m.append_children(root, &[last]).unwrap();
        let keys: Vec<_> = (0..COUNT).map(|_| element(&mut m)).collect();
        m.append_children(fragment, &keys).unwrap();
        m.insert_before(last, &[fragment]).unwrap();
        let other = element(&mut m);
        m.reparent_children(root, other).unwrap();
        m.append_children(root, &[other]).unwrap();
        m.replace_children(other, &keys).unwrap();
        m.finish();
        assert!(children(d, fragment).is_empty());
        assert_eq!(children(d, root), [other]);
        assert_eq!(children(d, other), keys);
        assert_eq!(d.node(last).unwrap().parent(), None);
    });
}

#[test]
fn repeated_children_and_the_anchor_itself_keep_their_order() {
    within_limit(|d| {
        let root = d.root();
        let mut m = d.mutate();
        let [a, b, c, anchor] = std::array::from_fn(|_| element(&mut m));
        m.append_children(root, &[a, anchor]).unwrap();
        m.insert_before(anchor, &[b, c, anchor, b]).unwrap();
        m.append_children(root, &[a, a]).unwrap();
        m.finish();
        assert_eq!(children(d, root), [c, b, anchor, a]);
    });
}

#[test]
fn elements_are_found_by_id_without_a_search() {
    within_limit(|d| {
        let root = d.root();
        let id = QualName::new(None, ns!(), "id".into());
        let mut m = d.mutate();
        for i in 0..COUNT {
            let child = element(&mut m);
            m.set_attribute(child, id.clone(), &format!("n{i}"))
                .unwrap();
            m.append_children(root, &[child]).unwrap();
        }
        for i in 0..COUNT {
            let found = d.element_by_id(&format!("n{i}"));
            assert_eq!(found, d.node(root).unwrap().child_at(i));
        }
        assert_eq!(d.element_by_id("missing"), None);
    });
}
