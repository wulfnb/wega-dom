//! Wega-owned flat document storage. No layout, VM, network, or alternate tree.
use crate::changes::{Change, ChangeKind, ChangeLog};
use crate::{
    DocumentMutation, DocumentView, ElementName, MutationClock, MutationEpoch, MutationError,
    Mutator, NewAttribute, NodeKey, NodeKind, NodeView,
};
use html5ever::QualName;
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::atomic::{AtomicU64, Ordering};
use url::Url;

// Keys are not reused, even across documents, so a stale/foreign wrapper cannot
// alias a new allocation. Exhaustion fails before reuse instead of wrapping.
static NEXT_KEY: AtomicU64 = AtomicU64::new(1);
fn key() -> NodeKey {
    NodeKey::from_u64(
        NEXT_KEY
            .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |n| n.checked_add(1))
            .expect("document identity space exhausted"),
    )
}
#[derive(Clone)]
enum Data {
    Document,
    Fragment,
    Element(QualName, Vec<NewAttribute>),
    Text(String),
    Comment(String),
}
struct Node {
    data: Data,
    parent: Option<NodeKey>,
    // A queue, so that emptying a long list from the front is as cheap as from the back.
    children: VecDeque<NodeKey>,
    template: Option<NodeKey>,
    // Ownership is separate from observable DOM parentage for template contents.
    owner: Option<NodeKey>,
}
impl Node {
    fn new(data: Data) -> Self {
        Self {
            data,
            parent: None,
            children: VecDeque::new(),
            template: None,
            owner: None,
        }
    }
}
/// Coalesced invalidations, consumed by the eventual style/layout owner.
#[derive(Default, Debug)]
pub struct Invalidations {
    pub structure: bool,
    pub style: bool,
    pub layout: bool,
    pub nodes: HashSet<NodeKey>,
}
/// One authoritative tree, with no recursively owned nodes. Detached nodes remain
/// addressable until explicit collection; template fragments are owned by keys.
pub struct Document {
    nodes: HashMap<NodeKey, Node>,
    root: NodeKey,
    url: Url,
    epoch: u64,
    dirty: Invalidations,
    log: ChangeLog,
    /// The elements with each `id` or `name`, also detached ones, in no particular order.
    names: HashMap<String, Vec<NodeKey>>,
}
/// Whether `Document::names` lists the values of this attribute.
fn is_name(name: &QualName) -> bool {
    matches!(&*name.local, "id" | "name")
}
impl Document {
    pub fn new(url: Url) -> Self {
        let root = key();
        Self {
            nodes: HashMap::from([(root, Node::new(Data::Document))]),
            root,
            url,
            epoch: 0,
            dirty: Invalidations::default(),
            log: ChangeLog::default(),
            names: HashMap::new(),
        }
    }
    /// Update the committed document URL (history policy is enforced by the host).
    pub fn set_base_url(&mut self, url: Url) {
        self.url = url;
    }
    /// The owner edge is separate from observable DOM parentage.
    pub fn template_owner(&self, key: NodeKey) -> Option<NodeKey> {
        self.nodes.get(&key)?.owner
    }
    pub fn template_contents_key(&self, key: NodeKey) -> Option<NodeKey> {
        self.nodes.get(&key)?.template
    }
    pub fn node_count(&self) -> usize {
        self.nodes.len()
    }
    pub fn is_fragment(&self, key: NodeKey) -> bool {
        self.nodes
            .get(&key)
            .is_some_and(|n| matches!(n.data, Data::Fragment))
    }
    pub fn create_fragment(&mut self) -> NodeKey {
        self.allocate(Data::Fragment)
    }
    pub fn take_invalidations(&mut self) -> Invalidations {
        std::mem::take(&mut self.dirty)
    }
    fn allocate(&mut self, data: Data) -> NodeKey {
        let key = key();
        if let Data::Element(_, attrs) = &data {
            for attr in attrs.iter().filter(|a| is_name(&a.name)) {
                let named = self.names.entry(attr.value.to_string()).or_default();
                named.push(key);
            }
        }
        self.nodes.insert(key, Node::new(data));
        key
    }
    fn forget_name(&mut self, key: NodeKey, name: &str) {
        let Some(named) = self.names.get_mut(name) else {
            return;
        };
        if let Some(at) = named.iter().rposition(|k| *k == key) {
            named.swap_remove(at);
        }
        if named.is_empty() {
            self.names.remove(name);
        }
    }
    fn is_connected(&self, key: NodeKey) -> bool {
        let mut at = key;
        while let Some(parent) = self.nodes.get(&at).and_then(|n| n.parent) {
            at = parent;
        }
        at == self.root
    }
    /// The elements of the tree with this `id` or `name` that `wanted` accepts, in order.
    fn named(&self, name: &str, wanted: impl Fn(DocumentNode<'_>) -> bool) -> Vec<NodeKey> {
        let all = self.names.get(name).map_or(&[][..], Vec::as_slice);
        let accept = |k: &NodeKey| self.node(*k).is_some_and(&wanted);
        let mut found = Vec::new();
        for key in all.iter().copied().filter(accept) {
            // An element with the same `id` and `name` is listed twice.
            if !found.contains(&key) && self.is_connected(key) {
                found.push(key);
            }
            if found.len() > 1 {
                // Only the tree knows their order.
                let tree = crate::preorder(self, self.root);
                return tree.filter(accept).collect();
            }
        }
        found
    }
    fn get(&self, key: NodeKey) -> Result<&Node, MutationError> {
        self.nodes.get(&key).ok_or(MutationError::Stale(key))
    }
    /// The changes since the document had this `epoch`, or `None` if it was too long ago.
    pub fn changes_since(&self, epoch: u64) -> Option<impl Iterator<Item = &Change>> {
        self.log.since(epoch)
    }
    fn changed(&mut self, key: NodeKey, kind: ChangeKind) {
        self.epoch = self.epoch.wrapping_add(1);
        self.dirty.structure |= kind == ChangeKind::Children;
        self.log.push(self.epoch, Change { key, kind });
        self.dirty.style = true;
        self.dirty.layout = true;
        if self.nodes.contains_key(&key) {
            self.dirty.nodes.insert(key);
        }
    }
    fn container(&self, key: NodeKey) -> Result<(), MutationError> {
        match self.get(key)?.data {
            Data::Text(_) | Data::Comment(_) => Err(MutationError::InvalidParent(key)),
            _ => Ok(()),
        }
    }
    fn element(&self, key: NodeKey) -> Result<(), MutationError> {
        match self.get(key)?.data {
            Data::Element(..) => Ok(()),
            _ => Err(MutationError::NotElement(key)),
        }
    }
    fn validate(&self, parent: NodeKey, children: &[NodeKey]) -> Result<(), MutationError> {
        self.container(parent)?;
        // Only the parent itself and nodes with something below them can close a cycle, so
        // adding a leaf does not walk the ancestors.
        let mut suspects = HashSet::new();
        for &child in children {
            let n = self.get(child)?;
            if child == parent || !n.children.is_empty() || n.template.is_some() {
                suspects.insert(child);
            }
        }
        let mut at = (!suspects.is_empty()).then_some(parent);
        while let Some(k) = at {
            if suspects.contains(&k) {
                return Err(MutationError::HierarchyCycle { parent, child: k });
            }
            let n = self.get(k)?;
            at = n.parent.or(n.owner);
        }
        if children.contains(&self.root) {
            return Err(MutationError::InvalidParent(self.root));
        }
        Ok(())
    }
    fn expand_fragments(&self, children: &[NodeKey]) -> Result<Vec<NodeKey>, MutationError> {
        let mut result = Vec::new();
        for &key in children {
            let n = self.get(key)?;
            if matches!(n.data, Data::Fragment) {
                result.extend(&n.children);
            } else {
                result.push(key);
            }
        }
        Ok(result)
    }
    fn detach(&mut self, key: NodeKey) {
        let parent = self.nodes.get_mut(&key).and_then(|n| n.parent.take());
        if let Some(parent) = parent {
            let siblings = &mut self.nodes.get_mut(&parent).unwrap().children;
            if siblings.back() == Some(&key) {
                siblings.pop_back();
            } else if let Some(index) = siblings.iter().position(|k| *k == key) {
                siblings.remove(index);
            }
            self.children_left(parent);
        }
    }
    /// Detaches all children in one step and returns them.
    fn detach_children(&mut self, parent: NodeKey) -> VecDeque<NodeKey> {
        let children = self
            .nodes
            .get_mut(&parent)
            .map(|n| std::mem::take(&mut n.children))
            .unwrap_or_default();
        for child in &children {
            self.nodes.get_mut(child).unwrap().parent = None;
        }
        if !children.is_empty() {
            self.children_left(parent);
        }
        children
    }
    fn children_left(&mut self, parent: NodeKey) {
        self.dirty.nodes.insert(parent);
        // The epoch moves on when the whole operation is done.
        let kind = ChangeKind::Children;
        self.log.push(self.epoch + 1, Change { key: parent, kind });
    }
    /// Validates, then inserts `children`, with fragments replaced by their contents.
    fn place(
        &mut self,
        parent: NodeKey,
        anchor: Option<NodeKey>,
        children: &[NodeKey],
    ) -> Result<(), MutationError> {
        self.validate(parent, children)?;
        let expanded = self.expand_fragments(children)?;
        self.validate(parent, &expanded)?;
        // A child that comes from elsewhere is a change; only a move within the parent
        // needs the old order to tell.
        let stays = |k: &NodeKey| self.nodes[k].parent == Some(parent);
        let old = expanded
            .iter()
            .all(stays)
            .then(|| self.nodes[&parent].children.clone());
        for &child in children {
            if self.is_fragment(child) {
                self.detach_children(child);
            }
        }
        self.insert(parent, anchor, &expanded);
        if old.is_none_or(|old| self.nodes[&parent].children != old) {
            self.changed(parent, ChangeKind::Children);
        }
        Ok(())
    }
    // Inputs already validated. Repeated children move to their last position.
    fn insert(&mut self, parent: NodeKey, anchor: Option<NodeKey>, children: &[NodeKey]) {
        let mut seen = HashSet::new();
        let mut moved: Vec<_> = children
            .iter()
            .rev()
            .copied()
            .filter(|&k| Some(k) != anchor && (children.len() == 1 || seen.insert(k)))
            .collect();
        moved.reverse();
        for &child in &moved {
            self.detach(child);
            self.nodes.get_mut(&child).unwrap().parent = Some(parent);
        }
        let siblings = &mut self.nodes.get_mut(&parent).unwrap().children;
        let index = anchor
            .and_then(|a| siblings.iter().position(|k| *k == a))
            .unwrap_or(siblings.len());
        if let [child] = moved[..] {
            siblings.insert(index, child);
        } else {
            let after = siblings.split_off(index);
            siblings.extend(moved);
            siblings.extend(after);
        }
    }
}
#[derive(Clone, Copy)]
pub struct DocumentNode<'a>(&'a Node);
impl<'a> DocumentNode<'a> {
    /// An opaque token tied to this immutable document borrow. A matcher may
    /// compare node identity without forging pointers from integer keys.
    pub fn identity_token(self) -> &'a impl Sized {
        self.0
    }
}
impl<'a> NodeView<'a> for DocumentNode<'a> {
    fn is_fragment(self) -> bool {
        matches!(self.0.data, Data::Fragment)
    }
    fn kind(self) -> NodeKind {
        match self.0.data {
            // The current engine-neutral contract represents fragment containers
            // as document-kind nodes, as does the existing parser adapter.
            Data::Document | Data::Fragment => NodeKind::Document,
            Data::Element(..) => NodeKind::Element,
            Data::Text(_) => NodeKind::Text,
            Data::Comment(_) => NodeKind::Comment,
        }
    }
    fn text(self) -> Option<&'a str> {
        match &self.0.data {
            Data::Text(s) | Data::Comment(s) => Some(s),
            _ => None,
        }
    }
    fn qual_name(self) -> Option<&'a QualName> {
        match &self.0.data {
            Data::Element(n, _) => Some(n),
            _ => None,
        }
    }
    fn element_name(self) -> Option<ElementName<'a>> {
        self.qual_name().map(|n| ElementName {
            local: &n.local,
            namespace: &n.ns,
            prefix: n.prefix.as_deref(),
        })
    }
    fn attr(self, name: &str) -> Option<&'a str> {
        self.attributes()
            .find(|(n, _)| &*n.local == name)
            .map(|(_, v)| v)
    }
    fn parent(self) -> Option<NodeKey> {
        self.0.parent
    }
    fn children(self) -> impl ExactSizeIterator<Item = NodeKey> + DoubleEndedIterator + 'a {
        self.0.children.iter().copied()
    }
    fn child_at(self, index: usize) -> Option<NodeKey> {
        self.0.children.get(index).copied()
    }
    fn attributes(self) -> impl Iterator<Item = (&'a QualName, &'a str)> + 'a {
        let attrs = match &self.0.data {
            Data::Element(_, attrs) => attrs.as_slice(),
            _ => &[],
        };
        attrs.iter().map(|a| (&a.name, a.value.as_str()))
    }
}
impl DocumentView for Document {
    type Node<'a> = DocumentNode<'a>;
    fn node(&self, key: NodeKey) -> Option<Self::Node<'_>> {
        self.nodes.get(&key).map(DocumentNode)
    }
    fn root(&self) -> NodeKey {
        self.root
    }
    fn base_url(&self) -> &Url {
        &self.url
    }
    fn ownership_parent(&self, key: NodeKey) -> Option<NodeKey> {
        let node = self.nodes.get(&key)?;
        node.parent.or(node.owner)
    }
    fn owned_fragment(&self, key: NodeKey) -> Option<NodeKey> {
        self.template_contents_key(key)
    }
    fn element_by_id(&self, id: &str) -> Option<NodeKey> {
        let found = self.named(id, |n| n.attr("id") == Some(id));
        found.first().copied()
    }
    fn version(&self) -> Option<u64> {
        Some(self.epoch)
    }
    fn elements_named(&self, name: &str) -> Vec<NodeKey> {
        self.named(name, |n| {
            n.attr("id") == Some(name) || n.attr("name") == Some(name)
        })
    }
}
impl MutationClock for Document {
    fn mutation_epoch(&self) -> MutationEpoch {
        MutationEpoch::from_u64(self.epoch)
    }
}
impl DocumentMutation for Document {
    type Mutator<'a> = DocumentMutator<'a>;
    fn mutate(&mut self) -> Self::Mutator<'_> {
        DocumentMutator(self)
    }
    fn refresh_style_element(&mut self, key: NodeKey) {
        if self
            .node(key)
            .and_then(NodeView::element_name)
            .is_some_and(|n| n.local == "style")
        {
            self.dirty.style = true;
            self.dirty.layout = true;
            self.dirty.nodes.insert(key);
        }
    }
}
pub struct DocumentMutator<'a>(&'a mut Document);
impl Mutator for DocumentMutator<'_> {
    fn create_document(&mut self) -> NodeKey {
        self.0.allocate(Data::Document)
    }
    fn parent(&self, key: NodeKey) -> Option<NodeKey> {
        self.0.node(key)?.parent()
    }
    fn last_child(&self, key: NodeKey) -> Option<NodeKey> {
        self.0.node(key)?.children().next_back()
    }
    fn previous_sibling(&self, key: NodeKey) -> Option<NodeKey> {
        crate::sibling(self.0, key, false)
    }
    fn create_element(
        &mut self,
        name: QualName,
        attrs: impl IntoIterator<Item = NewAttribute>,
    ) -> NodeKey {
        let mut unique: Vec<NewAttribute> = Vec::new();
        for a in attrs {
            if !unique
                .iter()
                .any(|b| b.name.ns == a.name.ns && b.name.local == a.name.local)
            {
                unique.push(a);
            }
        }
        self.0.allocate(Data::Element(name, unique))
    }
    fn create_text(&mut self, text: &str) -> NodeKey {
        self.0.allocate(Data::Text(text.into()))
    }
    fn create_comment(&mut self, text: &str) -> NodeKey {
        self.0.allocate(Data::Comment(text.into()))
    }
    fn template_contents(&mut self, key: NodeKey) -> Result<NodeKey, MutationError> {
        self.0.element(key)?;
        if let Some(fragment) = self.0.get(key)?.template {
            return Ok(fragment);
        }
        let fragment = self.0.create_fragment();
        self.0.nodes.get_mut(&key).unwrap().template = Some(fragment);
        self.0.nodes.get_mut(&fragment).unwrap().owner = Some(key);
        Ok(fragment)
    }
    fn append_children(
        &mut self,
        parent: NodeKey,
        children: &[NodeKey],
    ) -> Result<(), MutationError> {
        self.0.place(parent, None, children)
    }
    fn insert_before(
        &mut self,
        anchor: NodeKey,
        children: &[NodeKey],
    ) -> Result<(), MutationError> {
        let parent = self
            .0
            .get(anchor)?
            .parent
            .ok_or(MutationError::Detached(anchor))?;
        self.0.place(parent, Some(anchor), children)
    }
    fn replace_children(
        &mut self,
        parent: NodeKey,
        children: &[NodeKey],
    ) -> Result<(), MutationError> {
        self.0.validate(parent, children)?;
        let expanded = self.0.expand_fragments(children)?;
        let (fragments, children) = (children, expanded.as_slice());
        self.0.validate(parent, children)?;
        // Detach first; a retained descendant stays live and is then moved.
        let old = self.0.detach_children(parent);
        for &child in fragments {
            if self.0.is_fragment(child) {
                self.0.detach_children(child);
            }
        }
        self.0.insert(parent, None, children);
        if self.0.get(parent)?.children != old {
            self.0.changed(parent, ChangeKind::Children);
        }
        Ok(())
    }
    fn remove(&mut self, key: NodeKey) -> Result<(), MutationError> {
        if self.0.get(key)?.parent.is_some() {
            self.0.detach(key);
            self.0.changed(key, ChangeKind::Children);
        }
        Ok(())
    }
    fn remove_and_drop(&mut self, key: NodeKey) -> Result<(), MutationError> {
        self.0.get(key)?;
        if key == self.0.root {
            return Err(MutationError::InvalidParent(key));
        }
        self.0.detach(key);
        let mut stack = vec![key];
        while let Some(k) = stack.pop() {
            if let Some(n) = self.0.nodes.remove(&k) {
                if let Data::Element(_, attrs) = &n.data {
                    for attr in attrs.iter().filter(|a| is_name(&a.name)) {
                        self.0.forget_name(k, &attr.value);
                    }
                }
                if let Some(owner) = n.owner.and_then(|k| self.0.nodes.get_mut(&k)) {
                    owner.template = None;
                }
                stack.extend(n.children);
                stack.extend(n.template);
                self.0.dirty.nodes.remove(&k);
            }
        }
        self.0.changed(key, ChangeKind::Children);
        Ok(())
    }
    fn reparent_children(&mut self, from: NodeKey, to: NodeKey) -> Result<(), MutationError> {
        self.0.container(from)?;
        self.0.container(to)?;
        let children: Vec<_> = self.0.get(from)?.children.iter().copied().collect();
        self.0.validate(to, &children)?;
        if from != to {
            self.0.detach_children(from);
            self.append_children(to, &children)?;
        }
        Ok(())
    }
    fn clone_node(&mut self, key: NodeKey, deep: bool) -> Result<NodeKey, MutationError> {
        let data = self.0.get(key)?.data.clone();
        let clone = self.0.allocate(data);
        if !deep {
            return Ok(clone);
        }
        let mut stack = vec![(key, clone)];
        while let Some((source, dest)) = stack.pop() {
            let n = self.0.get(source)?;
            let (children, template) = (n.children.clone(), n.template);
            for child in children {
                let child_clone = self.0.allocate(self.0.get(child)?.data.clone());
                self.0
                    .nodes
                    .get_mut(&dest)
                    .unwrap()
                    .children
                    .push_back(child_clone);
                self.0.nodes.get_mut(&child_clone).unwrap().parent = Some(dest);
                stack.push((child, child_clone));
            }
            if let Some(template) = template {
                let copy = self.0.create_fragment();
                self.0.nodes.get_mut(&dest).unwrap().template = Some(copy);
                self.0.nodes.get_mut(&copy).unwrap().owner = Some(dest);
                stack.push((template, copy));
            }
        }
        Ok(clone)
    }
    fn set_text(&mut self, key: NodeKey, text: &str) -> Result<(), MutationError> {
        let n = self
            .0
            .nodes
            .get_mut(&key)
            .ok_or(MutationError::Stale(key))?;
        let Data::Text(current) = &mut n.data else {
            return Err(MutationError::NotText(key));
        };
        if current != text {
            *current = text.into();
            self.0.changed(key, ChangeKind::Text);
        }
        Ok(())
    }
    fn append_text(&mut self, key: NodeKey, text: &str) -> Result<(), MutationError> {
        let n = self
            .0
            .nodes
            .get_mut(&key)
            .ok_or(MutationError::Stale(key))?;
        let Data::Text(current) = &mut n.data else {
            return Err(MutationError::NotText(key));
        };
        if !text.is_empty() {
            current.push_str(text);
            self.0.changed(key, ChangeKind::Text);
        }
        Ok(())
    }
    fn set_comment(&mut self, key: NodeKey, text: &str) -> Result<(), MutationError> {
        let Data::Comment(current) = &self.0.get(key)?.data else {
            return Err(MutationError::NotText(key));
        };
        if current != text {
            self.0.nodes.get_mut(&key).unwrap().data = Data::Comment(text.into());
            self.0.changed(key, ChangeKind::Text);
        }
        Ok(())
    }
    fn set_attribute(
        &mut self,
        key: NodeKey,
        name: QualName,
        value: &str,
    ) -> Result<(), MutationError> {
        self.0.element(key)?;
        let Data::Element(_, attrs) = &mut self.0.nodes.get_mut(&key).unwrap().data else {
            unreachable!()
        };
        let (named, mut old_name) = (is_name(&name), None);
        let change = if let Some(a) = attrs
            .iter_mut()
            .find(|a| a.name.ns == name.ns && a.name.local == name.local)
        {
            if a.value == value && a.name == name {
                return Ok(());
            }
            let old = std::mem::replace(&mut a.value, value.into());
            a.name = name;
            old_name = named.then(|| old.to_string());
            ChangeKind::attribute(&a.name, Some(old))
        } else {
            let change = ChangeKind::attribute(&name, None);
            attrs.push(NewAttribute {
                name,
                value: value.into(),
            });
            change
        };
        if let Some(old) = old_name {
            self.0.forget_name(key, &old);
        }
        if named {
            self.0.names.entry(value.into()).or_default().push(key);
        }
        self.0.changed(key, change);
        Ok(())
    }
    fn clear_attribute(&mut self, key: NodeKey, name: QualName) -> Result<(), MutationError> {
        self.0.element(key)?;
        let Data::Element(_, attrs) = &mut self.0.nodes.get_mut(&key).unwrap().data else {
            unreachable!()
        };
        let same = |a: &NewAttribute| a.name.ns == name.ns && a.name.local == name.local;
        if let Some(at) = attrs.iter().position(same) {
            let old = attrs.remove(at);
            if is_name(&old.name) {
                self.0.forget_name(key, &old.value);
            }
            let change = ChangeKind::attribute(&old.name, Some(old.value.to_string()));
            self.0.changed(key, change);
        }
        Ok(())
    }
    fn add_attributes_if_missing(
        &mut self,
        key: NodeKey,
        attrs: impl IntoIterator<Item = NewAttribute>,
    ) -> Result<(), MutationError> {
        self.0.element(key)?;
        let mut changed = false;
        let mut names = Vec::new();
        let Data::Element(_, current) = &mut self.0.nodes.get_mut(&key).unwrap().data else {
            unreachable!()
        };
        for a in attrs {
            if !current
                .iter()
                .any(|b| b.name.ns == a.name.ns && b.name.local == a.name.local)
            {
                names.extend(is_name(&a.name).then(|| a.value.to_string()));
                current.push(a);
                changed = true;
            }
        }
        for name in names {
            self.0.names.entry(name).or_default().push(key);
        }
        if changed {
            self.0.changed(key, ChangeKind::Attributes);
        }
        Ok(())
    }
}
