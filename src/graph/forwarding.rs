//! Language-independent forwarding of named callable arguments. Store local
//! call indexes only. Targets are snapshot-specific, never persisted as facts.
use super::*;

#[derive(Default, Serialize, Deserialize, Clone)]
pub(super) struct Flow {
    pub passes: Vec<Pass>,
    pub uses: Vec<(usize, usize, usize, String)>,
}
impl Flow {
    pub fn empty(&self) -> bool {
        self.passes.is_empty() && self.uses.is_empty()
    }
}
#[derive(Serialize, Deserialize, Clone)]
pub(super) struct Pass {
    pub caller: usize,
    pub call: usize,
    pub slot: String,
    pub argument: Option<usize>,
    pub forwarded: Option<(usize, String)>,
}
type Slot = (Id, String);
enum Source {
    Target(Id),
    Forward(Slot),
    Unknown,
}
fn target(slot: &Slot, inputs: &HashMap<Slot, Vec<Source>>, budget: &mut usize) -> Option<Id> {
    *budget = budget.checked_sub(1)?;
    let mut result = None;
    for value in inputs.get(slot)? {
        let id = match value {
            Source::Unknown => return None,
            Source::Target(id) => *id,
            Source::Forward(other) => target(other, inputs, budget)?,
        };
        if result.replace(id).is_some_and(|prev| prev != id) {
            return None;
        }
    }
    result
}
pub(super) fn link(g: &mut Graph) {
    let mut inputs = HashMap::<Slot, Vec<Source>>::new();
    let mut uses = vec![];
    for (file, m) in g.files.iter().enumerate() {
        let Some(facts) = m.facts.as_ref().filter(|_| !m.incomplete) else {
            continue;
        };
        for p in &facts.flow.passes {
            let calls = &m.functions[p.caller].calls;
            let Some(to) = calls[p.call].to else { continue };
            let source = if let Some((scope, name)) = &p.forwarded {
                Source::Forward(((file, *scope), name.clone()))
            } else if let Some(id) = p.argument.and_then(|n| calls.get(n)).and_then(|c| c.to) {
                Source::Target(id)
            } else {
                Source::Unknown
            };
            inputs.entry((to, p.slot.clone())).or_default().push(source);
        }
        for (caller, call, scope, name) in &facts.flow.uses {
            uses.push((file, *caller, *call, ((file, *scope), name.clone())));
        }
    }
    for (i, j, k, slot) in uses {
        let call = &mut g.files[i].functions[j].calls[k];
        call.to = target(&slot, &inputs, &mut 32);
        call.callback = call.to.is_some();
    }
}
