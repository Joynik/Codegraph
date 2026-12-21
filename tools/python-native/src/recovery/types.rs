//! Bounded fallback for receivers with a statically known class or constructor return.
use super::*;
use ruff_python_ast::{ExprAttribute, StmtClassDef};

#[derive(Default, Clone, Copy)]
pub(super) struct Context {
    pub class: Option<Key>,
    pub receiver: Option<Key>,
}
#[derive(Default)]
pub(super) struct Classes {
    globals: HashMap<File, HashMap<String, Key>>,
    items: HashMap<Key, Class>,
    returns: HashMap<Key, (Key, bool)>,
    properties: HashSet<Key>,
}
struct Class {
    bases: Vec<Key>,
    methods: HashMap<String, Key>,
}

fn binding<'db>(model: &SemanticModel<'db>, expr: &Expr) -> Option<ResolvedDefinition<'db>> {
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

fn key(db: &ProjectDatabase, def: ResolvedDefinition<'_>) -> Key {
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
        for stmt in &c.body {
            if let Stmt::FunctionDef(f) = stmt {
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
        self.items
            .insert((file, c.name.start()), Class { bases, methods });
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
    fn lookup(&self, class: Key, name: &str, skip: bool, depth: u8) -> Option<Key> {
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
