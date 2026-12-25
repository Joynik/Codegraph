//! Bounded fallback for receivers with a statically known class or constructor return.
use super::*;
use ruff_python_ast::{ExprAttribute, StmtClassDef};

#[derive(Default, Clone, Copy)]
pub(super) struct Context {
    pub class: Option<Key>,
    pub receiver: Option<Key>,
}
#[derive(Default)]
pub(crate) struct Classes {
    globals: HashMap<File, HashMap<String, Key>>,
    items: HashMap<Key, Class>,
    returns: HashMap<Key, (Key, bool)>,
    properties: HashSet<Key>,
    pub(super) rebound: HashSet<Key>,
    overrides: HashMap<Key, HashSet<String>>,
}
struct Class {
    bases: Vec<Key>,
    methods: HashMap<String, Key>,
    fields: HashSet<String>,
}

pub(super) fn binding<'db>(
    model: &SemanticModel<'db>,
    expr: &Expr,
) -> Option<ResolvedDefinition<'db>> {
    let defs = match expr {
        Expr::Name(n) => definitions_for_name(
            model,
            n.id.as_str(),
            n.into(),
            ImportAliasResolution::ResolveAliases,
        ),
        Expr::Attribute(a) => definitions_for_attribute(model, a),
        _ => return None,
    };
    codegraph_api::single(defs.into_iter())
}

pub(super) fn key(db: &ProjectDatabase, def: ResolvedDefinition<'_>) -> Key {
    let range = def.focus_range(db);
    (range.file(), range.start())
}

pub(super) fn decorated(f: &ruff_python_ast::StmtFunctionDef, names: &[&str]) -> bool {
    f.decorator_list.iter().any(|d| match &d.expression {
        Expr::Name(n) => names.contains(&n.id.as_str()),
        Expr::Attribute(a) => names.contains(&a.attr.as_str()),
        _ => false,
    })
}

impl Classes {
    // All keys are local to a source file until index_overrides links the bases.
    pub fn merge(&mut self, other: Self) {
        self.globals.extend(other.globals);
        self.items.extend(other.items);
        self.returns.extend(other.returns);
        self.properties.extend(other.properties);
        self.rebound.extend(other.rebound);
        self.overrides.extend(other.overrides);
    }

    pub(super) fn property(&self, key: Key) -> bool {
        self.properties.contains(&key)
    }
    pub fn index(&mut self, db: &ProjectDatabase, file: ProgramFile<'_>) {
        let model = SemanticModel::new(db, file);
        let module = parsed_module(db, file.python_file(db)).load(db);
        let source = file.file(db);
        let mut globals = HashMap::new();
        for stmt in &module.syntax().body {
            match stmt {
                Stmt::ClassDef(c) => self.register(db, &model, c),
                Stmt::FunctionDef(f) => {
                    self.return_class(db, &model, f);
                    globals.insert(f.name.to_string(), (source, f.name.start()));
                }
                Stmt::ImportFrom(s) => {
                    for a in &s.names {
                        if let Some(d) = codegraph_api::single(
                            ty_python_semantic::definitions_for_imported_symbol(
                                &model,
                                s,
                                a.name.as_str(),
                                ImportAliasResolution::ResolveAliases,
                            )
                            .into_iter(),
                        ) && d
                            .definition()
                            .is_some_and(|d| matches!(d.kind(db), DefinitionKind::Function(_)))
                        {
                            globals.insert(
                                a.asname.as_ref().unwrap_or(&a.name).to_string(),
                                key(db, d),
                            );
                        }
                    }
                }
                _ => {}
            }
        }
        self.globals.insert(source, globals);
    }
    pub fn register(&mut self, db: &ProjectDatabase, model: &SemanticModel<'_>, c: &StmtClassDef) {
        let file = model.program_file().file(db);
        let bases = c
            .bases()
            .iter()
            .filter_map(|expr| binding(model, expr).map(|d| key(db, d)))
            .collect();
        let mut methods = HashMap::new();
        let mut fields = HashSet::new();
        let mut written = HashSet::new();
        let mut variable = HashSet::new();
        for stmt in &c.body {
            if let Stmt::Assign(a) = stmt {
                for target in &a.targets {
                    if let Expr::Name(n) = target {
                        fields.insert(n.id.to_string());
                        // A constructor stored on a class is an overridable default.
                        if matches!(a.value.as_ref(), Expr::Name(_) | Expr::Attribute(_))
                            && binding(model, &a.value)
                                .and_then(|d| d.definition())
                                .is_some_and(|d| matches!(d.kind(db), DefinitionKind::Class(_)))
                        {
                            variable.insert(n.id.to_string());
                        }
                        if let Expr::Call(call) = a.value.as_ref()
                            && matches!(call.func.as_ref(),Expr::Name(wrapper) if matches!(wrapper.id.as_str(),"classmethod"|"staticmethod"))
                            && matches!(call.arguments.args.as_ref(),[Expr::Name(arg)] if arg.id==n.id)
                            && let Some(&method) = methods.get(n.id.as_str())
                        {
                            self.rebound.insert(method);
                        }
                    }
                }
            }
            if let Stmt::AnnAssign(a) = stmt
                && a.value.is_some()
                && let Expr::Name(n) = a.target.as_ref()
            {
                fields.insert(n.id.to_string());
            }
            if let Stmt::FunctionDef(f) = stmt {
                let mut collector = Fields {
                    parameters: f
                        .parameters
                        .iter_non_variadic_params()
                        .skip(1)
                        .map(|p| p.name().as_str())
                        .collect(),
                    written: &mut written,
                    variable: &mut variable,
                };
                collector.visit_body(&f.body);
                let at = (file, f.name.start());
                if decorated(
                    f,
                    &["property", "cached_property", "getter", "setter", "deleter"],
                ) {
                    self.properties.insert(at);
                }
                methods.insert(f.name.to_string(), at);
                self.return_class(db, model, f);
            }
        }
        fields.extend(written);
        if !variable.is_empty() {
            self.overrides
                .entry((file, c.name.start()))
                .or_default()
                .extend(variable);
        }
        self.items.insert(
            (file, c.name.start()),
            Class {
                bases,
                methods,
                fields,
            },
        );
    }
    // Index only declarations that can be shadowed by a concrete descendant.
    // Keep file identities so unrelated classes with the same name never interact.
    pub(super) fn index_overrides(&mut self) {
        for child in self.items.values() {
            let mut pending = child.bases.clone();
            let mut seen = HashSet::new();
            while let Some(base) = pending.pop() {
                if !seen.insert(base) {
                    continue;
                }
                let Some(parent) = self.items.get(&base) else {
                    continue;
                };
                for field in child.fields.iter().chain(child.methods.keys()) {
                    if parent.fields.contains(field) || parent.methods.contains_key(field) {
                        self.overrides
                            .entry(base)
                            .or_default()
                            .insert(field.clone());
                    }
                }
                pending.extend(&parent.bases);
            }
        }
    }
    pub(super) fn may_override(&self, class: Key, name: &str) -> bool {
        self.dynamic_member(class, name, 12)
    }

    fn dynamic_member(&self, class: Key, name: &str, depth: u8) -> bool {
        if depth == 0 {
            return true;
        }
        if self
            .overrides
            .get(&class)
            .is_some_and(|names| names.contains(name))
        {
            return true;
        }
        let Some(item) = self.items.get(&class) else {
            return false;
        };
        if item.methods.contains_key(name) || item.fields.contains(name) {
            return false;
        }
        item.bases
            .iter()
            .any(|&base| self.dynamic_member(base, name, depth - 1))
    }
    pub fn return_class(
        &mut self,
        db: &ProjectDatabase,
        model: &SemanticModel<'_>,
        f: &ruff_python_ast::StmtFunctionDef,
    ) {
        // Only a direct return after an optional docstring. Branches require flow analysis.
        let Some(Stmt::Return(r)) = f.body.last() else {
            return;
        };
        if f.body.len() > 1
            && !(f.body.len() == 2
                && matches!(&f.body[0],Stmt::Expr(e) if matches!(e.value.as_ref(),Expr::StringLiteral(_))))
        {
            return;
        }
        let Some(Expr::Call(call)) = r.value.as_deref() else {
            return;
        };
        if let Some(d) = binding(model, &call.func)
            && d.definition()
                .is_some_and(|v| matches!(v.kind(db), DefinitionKind::Class(_)))
        {
            self.returns.insert(
                (model.program_file().file(db), f.name.start()),
                (key(db, d), f.is_async),
            );
        }
    }
    pub(super) fn lookup(&self, class: Key, name: &str, skip: bool, depth: u8) -> Option<Key> {
        if depth == 0 {
            return None;
        }
        let item = self.items.get(&class)?;
        if !skip && let Some(k) = item.methods.get(name) {
            return Some(*k);
        }
        let mut found = None;
        for &base in &item.bases {
            if let Some(k) = self.lookup(base, name, false, depth - 1) {
                if found.is_some_and(|v| v != k) {
                    return None;
                }
                found = Some(k);
            }
        }
        found
    }
}

impl Pass<'_> {
    pub(super) fn method(&self, attr: &ExprAttribute) -> Option<Key> {
        let name = attr.attr.as_str();
        let value = &*attr.value;
        if let Expr::Call(c) = value
            && matches!(&*c.func,Expr::Name(n) if n.id=="super")
            && c.arguments.is_empty()
        {
            return self.classes.lookup(self.context.receiver?, name, true, 12);
        }
        if let Expr::Name(_) = value
            && let Some(ResolvedDefinition::Module(m)) = binding(&self.model, value)
        {
            return self
                .classes
                .globals
                .get(&m.file(self.db))?
                .get(name)
                .copied();
        }
        self.classes
            .lookup(self.receiver(value, 5, false)?, name, false, 12)
    }
    fn receiver(&self, expr: &Expr, depth: u8, awaited: bool) -> Option<Key> {
        if depth == 0 {
            return None;
        }
        match expr {
            Expr::Name(n) if !awaited && matches!(n.id.as_str(), "self" | "cls") => {
                // ty may skip an unreachable block. Use the lexical parameter only if
                // there is no assignment competing with it in the enclosing scope.
                let d = match self.model.reaching_definitions(n) {
                    Some(reaching) if !reaching.definitions().is_empty() => {
                        codegraph_api::single(reaching.definitions().iter().copied())?
                    }
                    _ => binding(&self.model, expr)?.definition()?,
                };
                if matches!(d.kind(self.db), DefinitionKind::Parameter(_)) {
                    self.context.receiver
                } else {
                    None
                }
            }
            Expr::Name(n) => {
                let defs = self.model.reaching_definitions(n)?;
                let d = codegraph_api::single(defs.definitions().iter().copied())?;
                let DefinitionKind::Assignment(a) = d.kind(self.db) else {
                    return None;
                };
                if d.file(self.db) != self.source || a.unpack().is_some() {
                    return None;
                }
                let module = parsed_module(self.db, d.python_file(self.db)).load(self.db);
                self.receiver(a.value(&module), depth - 1, awaited)
            }
            Expr::Await(a) if !awaited => self.receiver(&a.value, depth - 1, true),
            Expr::Call(c) => {
                let k = if let Expr::Attribute(a) = &*c.func {
                    self.classes.lookup(
                        self.receiver(&a.value, depth - 1, false)?,
                        a.attr.as_str(),
                        false,
                        12,
                    )?
                } else {
                    key(self.db, binding(&self.model, &c.func)?)
                };
                if self.classes.items.contains_key(&k) {
                    (!awaited).then_some(k)
                } else {
                    let &(target, is_async) = self.classes.returns.get(&k)?;
                    (awaited == is_async).then_some(target)
                }
            }
            _ => None,
        }
    }
}

// A replaceable instance field can be populated from a constructor parameter
// or assigned along different control-flow paths. Do not descend into closures.
struct Fields<'a> {
    parameters: HashSet<&'a str>,
    written: &'a mut HashSet<String>,
    variable: &'a mut HashSet<String>,
}

impl Fields<'_> {
    fn parameter(&self, expr: &Expr) -> bool {
        matches!(expr,Expr::Name(n) if self.parameters.contains(n.id.as_str()))
    }

    fn write(&mut self, target: &Expr, value: &Expr) {
        let Expr::Attribute(attr) = target else {
            return;
        };
        if !matches!(attr.value.as_ref(),Expr::Name(n) if matches!(n.id.as_str(),"self"|"cls")) {
            return;
        }
        let field = attr.attr.as_str();
        if !self.written.insert(field.to_owned())
            || self.parameter(value)
            || matches!(value, Expr::If(_) | Expr::BoolOp(_))
            || matches!(value,Expr::Call(call) if self.parameter(&call.func))
        {
            self.variable.insert(field.to_owned());
        }
    }
}

impl<'ast> Visitor<'ast> for Fields<'_> {
    fn visit_stmt(&mut self, stmt: &'ast Stmt) {
        match stmt {
            Stmt::FunctionDef(_) | Stmt::ClassDef(_) => {}
            Stmt::Assign(a) => {
                for target in &a.targets {
                    self.write(target, &a.value);
                }
            }
            Stmt::AnnAssign(a) => {
                if let Some(value) = &a.value {
                    self.write(&a.target, value);
                }
            }
            _ => visitor::walk_stmt(self, stmt),
        }
    }
    fn visit_expr(&mut self, _: &'ast Expr) {}
}
