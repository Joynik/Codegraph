//! Snapshot-local dispatch keyed by declaration identity, never a global spelling.
use super::*;

type Methods = HashMap<String, Option<Id>>;
#[derive(Default)]
pub(super) struct Dispatch(
    HashMap<usize, HashMap<String, Methods>>,
    HashMap<(usize, String, String), Vec<Id>>,
);
impl Dispatch {
    pub fn add(&mut self, (file, owner): (usize, &str), name: &str, id: Id) {
        let slot = self
            .0
            .entry(file)
            .or_default()
            .entry(owner.into())
            .or_default()
            .entry(name.into())
            .or_insert(Some(id));
        if *slot != Some(id) {
            let list = self.1.entry((file, owner.into(), name.into())).or_default();
            if let Some(first) = slot.take() {
                list.push(first);
            }
            if !list.contains(&id) {
                list.push(id);
            }
        }
    }
    pub fn alternatives(&self, (file, owner): (usize, &str), name: &str) -> &[Id] {
        self.1
            .get(&(file, owner.into(), name.into()))
            .map_or(&[], Vec::as_slice)
    }
    pub fn methods(&self, (file, owner): (usize, &str)) -> Option<&Methods> {
        self.0.get(&file)?.get(owner)
    }
    pub fn get(&self, origin: (usize, &str), name: &str) -> Option<Id> {
        self.methods(origin)?.get(name).copied().flatten()
    }
    pub fn inherit(&mut self, defaults: Self) {
        for (file, owners) in defaults.0 {
            for (owner, methods) in owners {
                let dest = self.0.entry(file).or_default().entry(owner).or_default();
                for (name, id) in methods {
                    dest.entry(name).or_insert(id);
                }
            }
        }
    }
}
