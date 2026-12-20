//! Resolve Trait::method(&receiver, ...) against the declared implementation.
//! Never choose by method spelling or commit to a competing unknown receiver.
use super::*;

impl RustRules<'_> {
    pub(super) fn qualified_method(
        &self,
        from: Id,
        label: &str,
        name: &str,
        actual: &Ty,
    ) -> Option<Id> {
        let required = self.graph.rust_type(from.0, label, self.paths)?;
        let (file, owner) = self.declaration(actual)?;
        let key = (file, owner.as_str());
        let candidates = self
            .graph
            .dispatch
            .get(key, name)
            .into_iter()
            .chain(self.graph.dispatch.alternatives(key, name).iter().copied());
        let mut found = None;
        for id in candidates {
            let f = self.graph.function(id);
            let module = &self.graph.files[id.0];
            let Some(relation) = module
                .relations
                .iter()
                .find(|r| r.kind == "implements-method" && (r.line, r.column) == (f.line, f.col))
            else {
                continue;
            };
            let path = relation
                .detail
                .rsplit_once('.')?
                .0
                .split('<')
                .next()?
                .trim();
            if self.graph.rust_type(id.0, path, self.paths) != Some(required) {
                continue;
            }
            let sig = module.facts.as_ref()?.returns.get(&id.1)?;
            let owner = sig
                .owner
                .as_ref()?
                .instantiate(id.0, &HashMap::new(), &mut 64)?;
            let pattern = inference::expand_alias(self.graph, self, owner)?;
            if self.owner_matches(sig, &pattern, actual)? && found.replace(id).is_some() {
                return None;
            }
        }
        found
    }

    // A repeated generic parameter must denote the same type at every occurrence.
    fn owner_matches(&self, sig: &inference::Signature, pattern: &Ty, actual: &Ty) -> Option<bool> {
        let mut pending = vec![(pattern, actual)];
        let mut bindings = HashMap::new();
        let mut budget = 64usize;
        while let Some((p, a)) = pending.pop() {
            budget = budget.checked_sub(1)?;
            if p.0.is_empty() || a.0.is_empty() {
                return None;
            }
            if p.1.is_empty() && (sig.owner_generics.contains(&p.0) || sig.generics.contains(&p.0))
            {
                if let Some(old) = bindings.insert(&p.0, a)
                    && !self.compatible(old, a)
                {
                    return Some(false);
                }
                continue;
            }
            match (self.declaration(p), self.declaration(a)) {
                (Some(x), Some(y)) if x != y => return Some(false),
                (Some(_), Some(_)) => {}
                (None, None)
                    if self.standard(p)
                        && self.standard(a)
                        && p.head() == a.head()
                        && matches!(
                            p.head(),
                            "()" | "[]"
                                | "Option"
                                | "Result"
                                | "Vec"
                                | "Box"
                                | "str"
                                | "String"
                                | "bool"
                                | "usize"
                        ) => {}
                _ => return None,
            }
            if p.1.len() != a.1.len() || pending.len() + p.1.len() > budget {
                return None;
            }
            pending.extend(p.1.iter().zip(&a.1));
        }
        Some(true)
    }
}
