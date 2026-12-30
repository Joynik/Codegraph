//! Resolve member types along project and dependency superclass chains.
use super::*;
use codegraph_model::dart::External;
use inference::{Rules, Ty};

impl flow::DartRules<'_> {
    pub(super) fn parent_type(&self, t: &Ty) -> Option<Ty> {
        if let Some((file, class)) = self.declaration(t) {
            let facts = self.graph.files[file].facts.as_ref()?;
            let vars = &facts.fields.get(&class)?.0;
            let env = vars.iter().cloned().zip(t.1.iter().cloned()).collect();
            let mut base = facts
                .field_bases
                .get(&class)?
                .instantiate(file, &env, &mut 64)?;
            self.fill_defaults(&mut base, &mut 64)?;
            return Some(base);
        }
        let External::Class {
            parameters,
            base: Some(base),
            library,
            ..
        } = self.external(t.2, &t.0)?
        else {
            return None;
        };
        let core = matches!(base.name.as_str(), "Iterable" | "List" | "Set" | "Map");
        let mut parent = Ty::named(&base.name).with_origin(t.2);
        if !core && let Some((prefix, _)) = t.0.split_once('.') {
            parent.0 = format!("{prefix}.{}", base.name);
        }
        let vars = parameters
            .iter()
            .cloned()
            .zip(t.1.iter().cloned())
            .collect();
        let mut room = 64;
        for arg in &base.arguments {
            parent
                .1
                .push(Ty::named(arg).instantiate(t.2, &vars, &mut room)?);
        }
        if self.declaration(&parent).is_some() {
            return None;
        }
        if core {
            return Some(parent);
        }
        let External::Class {
            library: target, ..
        } = self.external(t.2, &parent.0)?
        else {
            return None;
        };
        (library == target || self.apis.shared(t.2, library, target, &t.0, &base.name))
            .then_some(parent)
    }

    pub(super) fn sdk_member(
        &self,
        t: &Ty,
        method: &str,
        callback: Option<(&str, usize)>,
    ) -> Option<Ty> {
        let mut receiver = t.clone();
        for _ in 0..16 {
            if let Some((file, owner)) = self.declaration(&receiver) {
                if let Some(base) = self.graph.files[file]
                    .facts
                    .as_ref()?
                    .extensions
                    .get(&owner)
                {
                    receiver = Ty::named(base).with_origin(file);
                    continue;
                }
                receiver = self.parent_type(&receiver)?;
                continue;
            }
            let External::Class {
                members,
                library,
                parameters,
                callbacks,
                ..
            } = self.external(receiver.2, &receiver.0)?
            else {
                return None;
            };
            if !members.contains_key(method) {
                receiver = self.parent_type(&receiver)?;
                continue;
            }
            let result = if let Some((label, i)) = callback {
                callbacks.get(method)?.get(label)?.get(i)?
            } else {
                members.get(method)?
            };
            if let Some(i) = parameters.iter().position(|s| s == result) {
                return receiver.1.get(i).cloned();
            }
            if result == receiver.0.rsplit('.').next()? {
                return Some(receiver);
            }
            if result.is_empty() {
                return None;
            }
            let label = if let Some((prefix, _)) = receiver.0.split_once('.') {
                let full = format!("{prefix}.{result}");
                if self.external(receiver.2, &full).is_some() {
                    full
                } else {
                    result.clone()
                }
            } else {
                result.clone()
            };
            let External::Class {
                library: target, ..
            } = self.external(receiver.2, &label)?
            else {
                return None;
            };
            if library != target
                && !self
                    .apis
                    .shared(receiver.2, library, target, &receiver.0, result)
            {
                return None;
            }
            return Some(Ty::named(&label).with_origin(receiver.2));
        }
        None
    }
}
