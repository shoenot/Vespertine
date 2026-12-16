use super::*;

#[derive(Debug)]
pub(super) struct Views<T> {
    pub(super) explicit: Option<Arc<T>>,
    pub(super) inherited: Option<Arc<T>>,
}

impl<T> Views<T> {
    fn unchanged() -> Self { Self { explicit: None, inherited: None } }

    pub(super) fn get(&self, mode: Delegation) -> Option<&Arc<T>> {
        match mode {
            Delegation::Local => None,
            Delegation::Explicit => self.explicit.as_ref(),
            Delegation::Inheritable => self.inherited.as_ref(),
        }
    }
}

impl Node {
    // children have already been frozen. reuse their projections even when
    // they came from another namespace via ExportTree
    pub(super) fn synthetic(children: Children, keep_empty: bool) -> Arc<Self> {
        fn filter(children: &Children, mode: Delegation) -> Option<Children> {
            let mut changed = None;
            for (name, edge) in children {
                if !edge.delegation.permits(mode) {
                    changed.get_or_insert_with(|| children.clone()).remove(name);
                } else if let Some(node) = edge.node.projected(mode) {
                    let out = changed.get_or_insert_with(|| children.clone());
                    if edge.binding.is_none() &&
                        matches!(node.as_ref(), Node::Synthetic { children, keep_empty: false, .. } if children.is_empty())
                    {
                        out.remove(name);
                    } else {
                        out.insert(name.clone(), Edge { node: node.clone(), ..edge.clone() });
                    }
                }
            }
            changed
        }

        let explicit = filter(&children, Delegation::Explicit);
        let inherited = filter(explicit.as_ref().unwrap_or(&children), Delegation::Inheritable)
            .map(|children| Arc::new(Self::Synthetic { children, keep_empty, views: Views::unchanged() }));
        let explicit = explicit.map(|children| Arc::new(Self::Synthetic {
            children, keep_empty, views: Views { explicit: None, inherited: inherited.clone() },
        }));
        let inherited = inherited.or_else(|| explicit.clone());
        Arc::new(Self::Synthetic { children, keep_empty, views: Views { explicit, inherited } })
    }

    pub(super) fn projected(&self, mode: Delegation) -> Option<&Arc<Self>> {
        match self {
            Self::Synthetic { views, .. } => views.get(mode),
            _ => None,
        }
    }
}

impl Namespace {
    pub(super) fn from_root(root: Edge) -> Arc<Self> {
        let with_node = |node: &Arc<Node>| Edge { node: node.clone(), ..root.clone() };
        let inherited = root.node.projected(Delegation::Inheritable)
            .map(|node| Arc::new(Self { root: with_node(node), views: Views::unchanged() }));
        let explicit = root.node.projected(Delegation::Explicit).map(|node| {
            if let Some(ns) = &inherited && Arc::ptr_eq(&ns.root.node, node) {
                return ns.clone();
            }
            Arc::new(Self { root: with_node(node), views: Views { explicit: None, inherited: inherited.clone() } })
        });
        Arc::new(Self { root, views: Views { explicit, inherited } })
    }
}

impl Location {
    pub(super) fn projected(&self, mode: Delegation) -> Result<Option<Self>> {
        let Some(ns) = self.namespace.views.get(mode) else { return Ok(None) };
        let mut out = Self::root(ns);
        for frame in self.route.iter().skip(1) {
            let edge = match out.edge().node.as_ref() {
                Node::Synthetic { children, .. } => {
                    let child = children.get(&frame.name).ok_or(Error::AccessDenied)?;
                    if matches!(child.node.as_ref(), Node::Slot { .. }) {
                        frame.edge.clone()
                    } else {
                        child.clone()
                    }
                },
                // Preserve the original backing identity for ancestry replay.
                Node::Backing { .. } => frame.edge.clone(),
                _ => return Err(Error::NotDirectory),
            };
            out.child(&frame.name, edge);
        }
        Ok(Some(out))
    }
}
