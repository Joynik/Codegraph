//! Resolve declaration-backed targets that call hierarchy omitted. Never guess by spelling.
use super::*;
use ruff_db::files::File;
use ruff_python_ast::{
    Expr, Stmt,
    visitor::{self, Visitor},
};
use ruff_text_size::Ranged;
use std::collections::HashSet;
use ty_python_core::definition::DefinitionKind;
use ty_python_semantic::ResolvedDefinition;
use ty_python_semantic::{
    ImportAliasResolution, SemanticModel, definitions_for_attribute, definitions_for_name,
};
mod dispatch;
mod types;
pub(super) use types::Classes;
use types::Context;

type Key = (File, TextSize);
type Index = HashMap<Key, Point>;

pub(super) fn resolve(
    db: &ProjectDatabase,
    sources: &[File],
    defs: &Index,
    mut classes: Classes,
    ws: &mut NativeWorkspace,
) {
    classes.index_overrides();
    let mut seen: HashMap<_, _> = ws.sites.iter().filter_map(|s| Some((s.1, s.2?))).collect();
    let mut uncertain = HashSet::new();
    // Only a definition can supply the caller. Keep imports and classes from
    // every module in the shared index, even when no body needs visiting.
    let mut bodies = vec![false; sources.len()];
    for def in &ws.definitions {
        bodies[def.at.0] = true;
    }
    for (id, &source) in sources.iter().enumerate() {
        if !bodies[id] {
            continue;
        }
        let file = db.program_file(source);
        let text = source_text(db, source);
        let lines = Lines::new(id, text.as_str());
        let module = parsed_module(db, file.python_file(db)).load_then_clear_on_drop(db);
        let model = SemanticModel::new(db, file);
        let mut pass = Pass {
            db,
            model,
            lines,
            defs,
            source,
            classes: &mut classes,
            context: Context::default(),
            uncertain: &mut uncertain,
            nonlocal: Vec::new(),
            caller: None,
            seen: &mut seen,
            ws,
        };
        pass.visit_body(&module.syntax().body);
    }
    ws.conditional
        .extend(uncertain.into_iter().filter(|s| seen.contains_key(s)));
    ws.conditional.sort_unstable();
    ws.conditional.dedup();
    ws.sites.sort_unstable_by_key(|s| (s.1, s.2));
}

struct Pass<'a> {
    db: &'a ProjectDatabase,
    model: SemanticModel<'a>,
    lines: Lines<'a>,
    defs: &'a Index,
    source: File,
    classes: &'a mut types::Classes,
    context: Context,
    caller: Option<Point>,
    seen: &'a mut HashMap<Point, Point>,
    uncertain: &'a mut HashSet<Point>,
    nonlocal: Vec<String>,
    ws: &'a mut NativeWorkspace,
}

impl Pass<'_> {
    fn record(&mut self, expr: &Expr, callback: bool) {
        let Some(caller) = self.caller else { return };
        let offset = match expr {
            Expr::Name(n) => n.start(),
            Expr::Attribute(a) => a.attr.start(),
            _ => return,
        };
        let site = self.lines.point(offset);
        if !callback {
            self.dispatch(expr, caller, site);
        }
        if self.seen.contains_key(&site) {
            return;
        }
        let mut candidates = match expr {
            Expr::Name(n) => definitions_for_name(
                &self.model,
                n.id.as_str(),
                n.into(),
                ImportAliasResolution::ResolveAliases,
            ),
            Expr::Attribute(a) => definitions_for_attribute(&self.model, a),
            _ => return,
        };
        // ty applies the project Python version and control-flow narrowing to reaching
        // definitions. Prefer a single local binding to all declarations in the scope.
        if candidates.len() > 1
            && let Expr::Name(n) = expr
            && let Some(reaching) = self.model.reaching_definitions(n)
            && reaching.identifies_all_bindings()
            && let Some(def) = codegraph_api::single(reaching.definitions().iter().copied())
            && !def.kind(self.db).is_import()
        {
            candidates.retain(|c| c.definition() == Some(def));
        }
        let mut target = if !callback
            && candidates.is_empty()
            && let Expr::Attribute(a) = expr
        {
            self.method(a).and_then(|key| self.defs.get(&key).copied())
        } else {
            None
        };
        let mut conditional = false;
        let mut rebound = false;
        for candidate in candidates {
            let Some(def) = candidate.definition() else {
                conditional = true;
                continue;
            };
            if !matches!(def.kind(self.db), DefinitionKind::Function(_)) {
                conditional = true;
                continue;
            }
            let loc = candidate.focus_range(self.db);
            rebound |= self.classes.rebound.contains(&(loc.file(), loc.start()));
            if self.classes.property((loc.file(), loc.start())) {
                return;
            }
            let Some(&point) = self.defs.get(&(loc.file(), loc.start())) else {
                conditional = true;
                continue;
            };
            if target.is_some_and(|old| old != point) {
                return;
            }
            target = Some(point);
        }
        if let Some(to) = target {
            self.seen.insert(site, to);
            self.ws.sites.push((caller, site, Some(to)));
            if callback {
                self.ws.callbacks.push(site)
            }
            if conditional && !rebound {
                self.ws.conditional.push(site)
            }
        }
    }
}

impl<'a> Visitor<'a> for Pass<'_> {
    fn visit_stmt(&mut self, stmt: &'a Stmt) {
        if let Stmt::FunctionDef(f) = stmt {
            // Defaults and decorators execute in the enclosing scope.
            for decorator in &f.decorator_list {
                self.visit_decorator(decorator)
            }
            self.visit_parameters(&f.parameters);
            if self.caller.is_some() {
                self.classes.return_class(self.db, &self.model, f);
            }
            let parent = self.context;
            self.context.receiver = self.context.class.filter(|_| {
                !types::decorated(f, &["staticmethod"])
                    && f.parameters
                        .iter_non_variadic_params()
                        .next()
                        .is_some_and(|p| matches!(p.name().as_str(), "self" | "cls"))
            });
            self.context.class = None;
            let old = self.caller;
            self.caller = self.defs.get(&(self.source, f.name.start())).copied();
            let previous = self.nonlocal.len();
            for stmt in &f.body {
                if let Stmt::Nonlocal(n) = stmt {
                    self.nonlocal
                        .extend(n.names.iter().map(ToString::to_string));
                }
            }
            self.visit_body(&f.body);
            self.nonlocal.truncate(previous);
            self.caller = old;
            self.context = parent;
        } else if let Stmt::ClassDef(c) = stmt {
            let old = self.context;
            self.context.class = Some((self.source, c.name.start()));
            if self.caller.is_some() {
                self.classes.register(self.db, &self.model, c);
            }
            visitor::walk_stmt(self, stmt);
            self.context = old;
        } else {
            // Class bodies execute immediately, unlike a nested method's body.
            visitor::walk_stmt(self, stmt);
        }
    }
    fn visit_expr(&mut self, expr: &'a Expr) {
        match expr {
            Expr::Call(c) => {
                self.record(&c.func, false);
                for arg in &c.arguments.args {
                    self.record(arg, true)
                }
                for kw in &c.arguments.keywords {
                    self.record(&kw.value, true)
                }
            }
            Expr::Lambda(l) => {
                if let Some(parameters) = &l.parameters {
                    self.visit_parameters(parameters)
                }
                return;
            }
            _ => {}
        }
        visitor::walk_expr(self, expr);
    }
    fn visit_annotation(&mut self, _: &'a Expr) {}
    fn visit_decorator(&mut self, d: &'a ruff_python_ast::Decorator) {
        self.record(&d.expression, false);
        self.visit_expr(&d.expression);
    }
}
