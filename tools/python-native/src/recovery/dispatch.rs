//! Classify existing hierarchy results as well as recovered calls. Alternatives
//! share one source location and never become separate unconditional calls.
use super::*;

impl Pass<'_> {
    pub(super) fn dispatch(&mut self, expr: &Expr, caller: Point, site: Point) {
        if let Expr::Attribute(attr) = expr {
            if let Some(class) = self.context.receiver
                && matches!(attr.value.as_ref(), Expr::Name(n) if matches!(n.id.as_str(),"self"|"cls"))
                && self.classes.may_override(class, attr.attr.as_str())
            {
                self.uncertain.insert(site);
            }
            return;
        }
        let Expr::Name(name) = expr else { return };
        if self.nonlocal.iter().any(|n| n == name.id.as_str()) {
            // A later invocation of the closure can change the captured cell.
            self.uncertain.insert(site);
        }
        let Some(flow) = self.model.reaching_definitions(name) else {
            return;
        };
        let defs = flow.definitions();
        let mut choices = Vec::new();
        let mut variable = defs.len() > 1;
        if defs.len() > 32 {
            self.uncertain.insert(site);
            return;
        }
        for &d in defs {
            if d.file(self.db) != self.source {
                continue;
            }
            match d.kind(self.db) {
                DefinitionKind::For(f) => {
                    let parsed = parsed_module(self.db, d.python_file(self.db)).load(self.db);
                    if !matches!(f.target(&parsed), Expr::Name(_)) {
                        self.uncertain.insert(site);
                        continue;
                    }
                    let items = match f.iterable(&parsed) {
                        Expr::List(v) => v.elts.as_slice(),
                        Expr::Tuple(v) => v.elts.as_slice(),
                        _ => {
                            self.uncertain.insert(site);
                            continue;
                        }
                    };
                    variable |= items.len() > 1;
                    if items.len() <= 32 {
                        for item in items {
                            self.choice(item, &mut choices)
                        }
                    }
                }
                DefinitionKind::Assignment(a) if a.unpack().is_none() => {
                    let parsed = parsed_module(self.db, d.python_file(self.db)).load(self.db);
                    let value = a.value(&parsed);
                    if let Expr::Call(call) = value {
                        // A selection from an iterator, mapping or decorator chain
                        // need not preserve the first target seen by call hierarchy.
                        variable |= matches!(call.func.as_ref(),Expr::Name(n) if n.id=="next")
                            || matches!(call.func.as_ref(),Expr::Attribute(a) if a.attr.as_str()=="get")
                            || call
                                .arguments
                                .args
                                .iter()
                                .any(|arg| matches!(arg,Expr::Name(n) if n.id==name.id));
                    } else if let Expr::Subscript(sub) = value {
                        if !matches!(
                            sub.slice.as_ref(),
                            Expr::StringLiteral(_) | Expr::NumberLiteral(_)
                        ) {
                            variable = true;
                            if let Expr::Dict(dict) = sub.value.as_ref()
                                && dict.items.len() <= 32
                            {
                                for item in &dict.items {
                                    self.choice(&item.value, &mut choices);
                                }
                            }
                        }
                    } else if let Expr::If(branch) = value {
                        if let Expr::BooleanLiteral(test) = branch.test.as_ref() {
                            self.choice(
                                if test.value {
                                    &branch.body
                                } else {
                                    &branch.orelse
                                },
                                &mut choices,
                            );
                            continue;
                        }
                        variable = true;
                        self.choice(&branch.body, &mut choices);
                        self.choice(&branch.orelse, &mut choices);
                    } else if variable {
                        self.choice(value, &mut choices);
                    }
                }
                DefinitionKind::Assignment(a) => {
                    let parsed = parsed_module(self.db, d.python_file(self.db)).load(self.db);
                    let value = a.value(&parsed);
                    variable |= matches!(value, Expr::If(_));
                    if let Expr::Name(n) = value
                        && let Some(source) = self.model.reaching_definitions(n)
                    {
                        variable |= source
                            .definitions()
                            .iter()
                            .any(|d| matches!(d.kind(self.db), DefinitionKind::For(_)));
                    }
                }
                DefinitionKind::Parameter(_) => {
                    self.uncertain.insert(site);
                }
                DefinitionKind::Function(_) if variable => {
                    let parsed = parsed_module(self.db, d.python_file(self.db)).load(self.db);
                    let loc = d.focus_range(self.db, &parsed);
                    if let Some(&target) = self.defs.get(&(loc.file(), loc.start())) {
                        choices.push(target);
                    }
                }
                _ => {}
            }
        }
        if !variable {
            return;
        }
        self.uncertain.insert(site);
        choices.sort_unstable();
        choices.dedup();
        for to in choices {
            if self.seen.get(&site) == Some(&to) {
                continue;
            }
            self.seen.entry(site).or_insert(to);
            self.ws.sites.push((caller, site, Some(to)));
        }
    }

    fn choice(&self, expr: &Expr, choices: &mut Vec<Point>) {
        let Some(def) = types::binding(&self.model, expr) else {
            return;
        };
        let kind = def.definition().map(|d| d.kind(self.db));
        let key = types::key(self.db, def);
        let target = match kind {
            Some(DefinitionKind::Function(_)) if !self.classes.property(key) => key,
            Some(DefinitionKind::Class(_)) => {
                let Some(init) = self.classes.lookup(key, "__init__", false, 12) else {
                    return;
                };
                init
            }
            _ => return,
        };
        if let Some(&point) = self.defs.get(&target) {
            choices.push(point)
        }
    }
}
