//! Language-independent type facts. Expression indices are local to the source
//! module. No resolved file ID survives a new graph publication.
use super::*;

pub(super) type Key = u32;

/// Source-order bindings shared by frontends. A declaration shadows an outer
/// binding only after its initializer. Unknown values still hide outer names.
struct Binding<'a> {
    start: usize,
    end: usize,
    name: &'a str,
    key: Option<Key>,
    after: Option<Option<Key>>,
}

#[derive(Default)]
pub(super) struct LexicalScope<'a> {
    pub vars: HashMap<&'a str, Option<Key>>,
    stack: Vec<(usize, &'a str, Option<Option<Key>>)>,
    pending: Vec<Binding<'a>>,
}
impl<'a> LexicalScope<'a> {
    pub fn capture(&self) -> Self {
        Self {
            vars: self.vars.clone(),
            ..Default::default()
        }
    }
    pub fn advance(&mut self, offset: usize) {
        while self.pending.last().is_some_and(|p| p.start <= offset) {
            let Binding {
                end,
                name,
                key,
                after,
                ..
            } = self.pending.pop().unwrap();
            let previous = self.vars.insert(name, key);
            self.stack.push((end, name, after.or(previous)));
        }
        while self.stack.last().is_some_and(|s| s.0 <= offset) {
            let (_, name, prior) = self.stack.pop().unwrap();
            if let Some(k) = prior {
                self.vars.insert(name, k);
            } else {
                self.vars.remove(name);
            }
        }
    }
    pub fn bind(&mut self, start: usize, name: &'a str, key: Option<Key>, end: usize) {
        self.pending.push(Binding {
            start,
            end,
            name,
            key,
            after: None,
        });
    }
    pub fn conditional(
        &mut self,
        start: usize,
        name: &'a str,
        value: Option<Key>,
        end: usize,
        facts: &mut Facts,
    ) {
        if self
            .stack
            .iter()
            .rev()
            .find(|s| s.1 == name)
            .is_some_and(|b| b.0 <= end)
        {
            self.bind(start, name, value, end);
            return;
        }
        let joined = self
            .vars
            .get(name)
            .copied()
            .flatten()
            .zip(value)
            .and_then(|(a, b)| facts.push(Expr::Join(a, b)));
        self.pending.push(Binding {
            start,
            end,
            name,
            key: value,
            after: Some(joined),
        });
    }
}

#[derive(Clone, Serialize, Deserialize, Default, PartialEq)]
pub(super) struct Ty(pub String, pub Vec<Ty>, #[serde(skip)] pub usize);

impl Ty {
    fn incomplete(&self) -> bool {
        self.0.is_empty() || self.1.iter().any(Self::incomplete)
    }

    fn accepts(&self, expected: &Self, rules: &dyn Rules) -> bool {
        self.0.is_empty()
            || (self.head() == expected.head()
                && self.1.len() == expected.1.len()
                && rules.declaration(self) == rules.declaration(expected)
                && (self.0 == expected.0 || rules.declaration(self).is_some())
                && self
                    .1
                    .iter()
                    .zip(&expected.1)
                    .all(|(a, b)| a.accepts(b, rules)))
    }

    pub fn named(name: &str) -> Self {
        Self(name.into(), Vec::new(), 0)
    }
    // Resolve type arguments too, e.g. a collection of nested types.
    pub fn qualify(&mut self, resolve: &impl Fn(&str) -> Option<String>) {
        if let Some(name) = resolve(&self.0) {
            self.0 = name
        }
        for arg in &mut self.1 {
            arg.qualify(resolve)
        }
    }
    pub fn head(&self) -> &str {
        self.0.rsplit("::").next().unwrap_or_default()
    }
    fn size(&self) -> usize {
        1 + self.1.iter().map(Self::size).sum::<usize>()
    }
    // Limit expansion as well as recursion: a generic may repeat a parameter.
    pub fn instantiate(&self, file: usize, env: &Bindings, budget: &mut usize) -> Option<Self> {
        if let Some(value) = env.get(self.0.as_str()) {
            *budget = budget.checked_sub(value.size())?;
            return Some(value.clone());
        }
        *budget = budget.checked_sub(1)?;
        Some(Self(
            self.0.clone(),
            self.1
                .iter()
                .map(|t| t.instantiate(file, env, budget))
                .collect::<Option<_>>()?,
            file,
        ))
    }
}

type Bindings = HashMap<String, Ty>;
#[derive(Clone, Serialize, Deserialize, Default)]
pub(super) struct Signature {
    pub output: Ty,
    pub parameters: Vec<Ty>,
    pub generics: Vec<String>,
    pub owner: Option<Ty>,
    pub owner_generics: Vec<String>,
    #[serde(default)]
    pub by_value: bool,
    #[serde(default)]
    pub item_refs: u8,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub nested_item_refs: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub item_parameter: Option<String>,
}

#[derive(Clone, Serialize, Deserialize)]
pub(super) enum Expr {
    Known(Ty),
    Constrained(Key, Key, usize),
    Borrow(Key, u8),
    Imported(String, String),
    Unit(String),
    Associated(String, String),
    Project(Key, String),
    CallbackOutput(usize, usize),
    Sequence(String, Vec<Key>),
    Join(Key, Key),
    Callback {
        call: Key,
        argument: usize,
        parameter: usize,
    },
    Variant(Key, String, String, String),
    Field(Key, String),
    PatternField(Key, String, String),
    Element(Key, usize, usize),
    Tuple(Vec<Key>),
    Invoke {
        site: (usize, usize),
        object: Option<Key>,
        args: Vec<Option<Key>>,
        types: Vec<Ty>,
    },
    Propagate(Key),
}
#[derive(Default, Clone, Serialize, Deserialize)]
pub(super) struct Variants {
    pub parameters: Vec<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub borrowed: BTreeMap<String, BTreeMap<String, u8>>,
    pub cases: BTreeMap<String, BTreeMap<String, Ty>>,
}
#[derive(Clone, Serialize, Deserialize)]
pub(super) enum Expected {
    Nested(Box<Expected>, Vec<(String, usize)>),
    Explicit(Ty),
    Field(Ty, String),
    Argument(Key, usize),
}
#[derive(Default, Clone, Serialize, Deserialize)]
pub(super) struct Facts {
    #[serde(default, skip_serializing_if = "forwarding::Flow::empty")]
    pub flow: forwarding::Flow,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub members: BTreeMap<usize, BTreeMap<String, String>>,
    // Parameter types are consumed during extraction, before publication.
    #[serde(skip)]
    pub named_callbacks: BTreeMap<String, BTreeMap<String, Vec<Ty>>>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub extensions: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub implications: Vec<(String, String)>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub first_arguments: BTreeMap<usize, Vec<(usize, Key)>>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub conversions: BTreeMap<usize, Vec<(usize, Key, Expected)>>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub conversion_inputs: BTreeMap<usize, Ty>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub element_refs: BTreeMap<Key, u8>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub field_element_refs: BTreeMap<String, BTreeMap<String, u8>>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub owned_items: BTreeMap<usize, (Ty, u8)>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub iterator_items: BTreeMap<usize, (Ty, u8)>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub reference_impls: BTreeMap<usize, String>,
    pub expressions: Vec<Expr>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub specializations: BTreeMap<usize, Ty>,
    pub generic_owners: BTreeMap<usize, String>,
    pub variants: BTreeMap<String, Variants>,
    pub units: Vec<String>,
    pub constructors: Vec<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub borrowed_fields: BTreeMap<String, BTreeMap<String, u8>>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub field_bases: BTreeMap<String, Ty>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub parsers: Vec<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub conditions: BTreeMap<usize, super::conditions::Condition>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub defaults: BTreeMap<String, Vec<(String, Option<Ty>)>>,
    pub aliases: BTreeMap<String, Ty>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub alias_parameters: BTreeMap<String, Vec<String>>,
    pub callbacks: BTreeMap<usize, BTreeMap<usize, Vec<Ty>>>,
    pub returns: BTreeMap<usize, Signature>,
    pub fields: BTreeMap<String, (Vec<String>, BTreeMap<String, Ty>)>,
}
impl Facts {
    pub fn push(&mut self, expr: Expr) -> Option<Key> {
        let id = Key::try_from(self.expressions.len()).ok()?;
        self.expressions.push(expr);
        Some(id)
    }
}

// Each frontend supplies name resolution and library semantics. Tuple
// projection, expression evaluation and parameter substitution are shared.
pub(super) trait Rules {
    fn redirects(&self, _call: &Call) -> bool {
        false
    }
    fn conversion(&self, _call: &Call, _source: &Ty, _target: &Ty) -> Option<Id> {
        None
    }
    fn associated(&self, _file: usize, _owner: &str, _name: &str) -> Option<Ty> {
        None
    }
    fn fill_defaults(&self, _: &mut Ty, _: &mut usize) -> Option<()> {
        Some(())
    }
    fn alias_origin(&self, ty: &Ty) -> Option<(usize, String)> {
        Some((ty.2, ty.0.clone()))
    }
    fn imported(&self, _: usize, _: &str, _: &str) -> Option<Ty> {
        None
    }
    fn declaration(&self, ty: &Ty) -> Option<(usize, String)>;
    fn field_declaration(&self, ty: &Ty, _: &str) -> Option<(usize, String)> {
        self.declaration(ty)
    }
    fn method(&self, ty: &Ty, name: &str) -> Option<Id>;
    fn site_method(&self, _: Id, ty: &Ty, call: &Call) -> Option<Id> {
        self.method(ty, &call.name)
    }
    fn overloads(&self, _: &Ty, _: &str) -> &[Id] {
        &[]
    }
    fn deref<'a>(&self, ty: &'a Ty) -> &'a Ty;
    fn project(&self, ty: &Ty, operation: &str) -> Option<Ty>;
    fn borrowed_projection(&self, ty: &Ty, operation: &str) -> Option<Ty> {
        self.project(ty, operation)
    }
    fn propagate(&self, ty: &Ty) -> Option<Ty>;
    fn compatible(&self, left: &Ty, right: &Ty) -> bool;
    fn expected_argument(&self, _: &Ty, _: &str, _: usize) -> Option<Ty> {
        None
    }
    fn uses_argument(&self, method: &str) -> bool;
    fn intrinsic(
        &self,
        file: usize,
        call: &Call,
        object: Option<&Ty>,
        argument: Option<Ty>,
        types: &[Ty],
    ) -> Option<Ty>;
}

impl Signature {
    // Use the same constraints when inferring a return, callback parameter
    // or conversion destination. Omit the argument currently being solved.
    fn substitutions(
        &self,
        origin: (usize, usize),
        receiver: Option<&Ty>,
        types: &[Ty],
        arguments: &[Option<Key>],
        skip: Option<usize>,
        mut evaluate: impl FnMut(Key) -> Option<Ty>,
    ) -> Option<Bindings> {
        let (caller, callee) = origin;
        let mut env = Bindings::new();
        if let Some(r) = receiver {
            if let Some(owner) = &self.owner {
                bind(owner, r, &self.owner_generics, &mut env)?;
            }
            if let Some(name) = &self.item_parameter
                && let Some(item) = r.1.first()
            {
                env.insert(name.clone(), item.clone());
            }
            env.insert("Self".into(), r.clone());
        }
        for (var, ty) in self.generics.iter().zip(types) {
            env.insert(
                var.clone(),
                ty.instantiate(caller, &Bindings::new(), &mut 64)?,
            );
        }
        if !self.generics.is_empty() || !self.owner_generics.is_empty() {
            for (pos, (pattern, arg)) in self.parameters.iter().zip(arguments).enumerate() {
                if Some(pos) != skip
                    && let Some(value) = arg.and_then(&mut evaluate)
                {
                    bind(pattern, &value, &self.generics, &mut env)?;
                    bind(pattern, &value, &self.owner_generics, &mut env)?;
                }
            }
            for var in self.generics.iter().chain(&self.owner_generics) {
                env.entry(var.clone()).or_default();
            }
        }
        if receiver.is_none()
            && let Some(owner) = &self.owner
        {
            env.insert("Self".into(), owner.instantiate(callee, &env, &mut 64)?);
        }
        Some(env)
    }
}

fn bind(pattern: &Ty, actual: &Ty, vars: &[String], env: &mut Bindings) -> Option<()> {
    if vars.contains(&pattern.0) && pattern.1.is_empty() {
        if actual.0.is_empty() {
            return Some(());
        }
        if env
            .get(&pattern.0)
            .is_some_and(|prior| !prior.0.is_empty() && prior != actual)
        {
            return None;
        }
        env.insert(pattern.0.clone(), actual.clone());
    } else if pattern.head() == actual.head() && pattern.1.len() == actual.1.len() {
        for (p, a) in pattern.1.iter().zip(&actual.1) {
            bind(p, a, vars, env)?;
        }
    }
    Some(())
}

pub(super) fn engine<'a>(
    graph: &'a Graph,
    path: &std::path::Path,
    paths: &'a HashMap<PathBuf, usize>,
    names: &'a HashMap<String, Vec<Id>>,
) -> Option<Engine<'a>> {
    let rules: Box<dyn Rules + 'a> = match language(path)? {
        "dart" => Box::new(dart::flow::DartRules {
            graph,
            paths,
            names,
        }),
        "swift" => Box::new(swift::flow::SwiftRules { graph, names }),
        "typescript" => Box::new(typescript::ScriptRules {
            graph,
            paths,
            names,
        }),
        "python" => Box::new(python::PythonRules {
            graph,
            paths,
            names,
        }),
        "rust" => Box::new(rust::RustRules { graph, paths }),
        _ => return None,
    };
    Some(Engine {
        graph,
        rules,
        cache: Default::default(),
    })
}

pub(super) struct Engine<'a> {
    pub graph: &'a Graph,
    rules: Box<dyn Rules + 'a>,
    cache: std::cell::RefCell<ExpressionCache>,
}
// Entries belong to one function and one immutable linking round. None marks
// an evaluation in progress. A failed or truncated search is never cached.
#[derive(Default)]
struct ExpressionCache {
    function: Option<Id>,
    values: HashMap<Key, Option<Ty>>,
    sites: HashMap<(usize, usize), usize>,
    pending: Vec<(usize, usize)>,
}
impl ExpressionCache {
    fn enter(&mut self, from: Id) {
        if self.function != Some(from) {
            self.function = Some(from);
            self.values.clear();
            self.sites.clear();
        }
    }
}
impl Engine<'_> {
    pub fn begin_call(&self) {
        self.cache.borrow_mut().pending.clear();
    }
    pub fn dependencies(&self, mut visit: impl FnMut((usize, usize))) {
        for &site in &self.cache.borrow().pending {
            visit(site);
        }
    }
    fn call_at(&self, from: Id, site: (usize, usize)) -> Option<&Call> {
        let call = self.lookup(from, site)?;
        if call.to.is_none() {
            self.cache.borrow_mut().pending.push(site);
        }
        Some(call)
    }
    fn lookup(&self, from: Id, site: (usize, usize)) -> Option<&Call> {
        let calls = &self.graph.function(from).calls;
        if !(32..=4096).contains(&calls.len()) {
            return calls
                .iter()
                .find(|c| !c.callback && (c.line, c.col) == site);
        }
        let mut cache = self.cache.borrow_mut();
        cache.enter(from);
        if cache.sites.is_empty() {
            for (i, c) in calls.iter().enumerate().filter(|(_, c)| !c.callback) {
                cache.sites.entry((c.line, c.col)).or_insert(i);
            }
        }
        calls.get(*cache.sites.get(&site)?)
    }

    pub fn redirects(&self, call: &Call) -> bool {
        self.rules.redirects(call)
    }
    fn argument_type(
        &self,
        from: Id,
        key: Key,
        pos: usize,
        budget: &mut usize,
        depth: u8,
    ) -> Option<Ty> {
        let Expr::Invoke {
            site,
            object,
            args,
            types,
        } = self.graph.files[from.0]
            .facts
            .as_ref()?
            .expressions
            .get(key as usize)?
        else {
            return None;
        };
        let call = self.call_at(from, *site)?;
        let Some((file, index)) = call.to else {
            if let Some(obj) = object {
                let receiver = self.eval(from, *obj, budget, depth + 1)?;
                return self.rules.expected_argument(&receiver, &call.name, pos);
            }
            let Receiver::Named(owner) = &call.receiver else {
                return None;
            };
            let ty = expand_alias(
                self.graph,
                self.rules.as_ref(),
                Ty::named(owner).with_origin(from.0),
            )?;
            let (file, label) = self.rules.declaration(&ty)?;
            let facts = self.graph.files[file].facts.as_ref()?;
            let variant = facts.variants.get(&label)?;
            let payload = variant.cases.get(&call.name)?.get(&pos.to_string())?;
            let env = variant.parameters.iter().cloned().zip(ty.1).collect();
            return payload.instantiate(file, &env, budget);
        };
        let sig = self.graph.files[file].facts.as_ref()?.returns.get(&index)?;
        let param = sig.parameters.get(pos)?;
        let mut eval = |k| self.eval(from, k, budget, depth + 1);
        let receiver = object.and_then(&mut eval);
        let env = sig.substitutions(
            (from.0, file),
            receiver.as_ref().map(|r| self.rules.deref(r)),
            types,
            args,
            Some(pos),
            eval,
        )?;
        param.instantiate(file, &env, budget)
    }
    pub fn conversion(&self, from: Id, call: &Call) -> Option<Id> {
        let (_, key, dest) = self.graph.files[from.0]
            .facts
            .as_ref()?
            .conversions
            .get(&call.line)?
            .iter()
            .find(|t| t.0 == call.col)?;
        let source = self.eval(from, *key, &mut 64, 0)?;
        let (dest, path) = match dest {
            Expected::Nested(inner, path) => (inner.as_ref(), path.as_slice()),
            other => (other, &[][..]),
        };
        let dest = match dest {
            Expected::Nested(..) => return None,
            Expected::Field(owner, name) => {
                let (file, label) = self.rules.declaration(&owner.clone().with_origin(from.0))?;
                let (vars, fields) = self.graph.files[file].facts.as_ref()?.fields.get(&label)?;
                let env = vars
                    .iter()
                    .cloned()
                    .zip(owner.1.iter().cloned().map(|v| v.with_origin(from.0)))
                    .collect();
                fields.get(name)?.instantiate(file, &env, &mut 64)?
            }
            Expected::Explicit(ty) => {
                let mut env = Bindings::new();
                let owner = self.graph.method_owner(from);
                if !owner.is_empty() {
                    env.insert("Self".into(), Ty::named(owner).with_origin(from.0));
                }
                ty.instantiate(from.0, &env, &mut 64)?
            }
            Expected::Argument(key, n) => self.argument_type(from, *key, *n, &mut 64, 0)?,
        };
        let mut dest = expand_alias(self.graph, self.rules.as_ref(), dest)?;
        for (container, index) in path {
            if !container.split('|').any(|k| k == dest.head()) {
                return None;
            }
            dest = expand_alias(
                self.graph,
                self.rules.as_ref(),
                dest.1.into_iter().nth(*index)?,
            )?;
        }
        self.rules.conversion(call, &source, &dest)
    }
    pub fn resolve(&self, from: Id, key: Key, call: &Call) -> Option<Id> {
        let name = &call.name;
        if let Some(Expr::Invoke { site, .. }) = self.graph.files[from.0]
            .facts
            .as_ref()?
            .expressions
            .get(key as usize)
            && let Some(id) = self.call_at(from, *site).and_then(|c| c.to)
            && let Some(member) = self.graph.files[id.0]
                .facts
                .as_ref()
                .and_then(|f| f.members.get(&id.1))
                .and_then(|m| m.get(name))
        {
            return single(
                self.graph.files[id.0]
                    .functions
                    .iter()
                    .enumerate()
                    .filter(|(_, f)| f.parent == Some(id.1) && f.name == *member)
                    .map(|(j, _)| (id.0, j)),
            );
        }
        let ty = self.eval(from, key, &mut 128, 0)?;
        self.rules.site_method(from, &ty, call).or_else(|| {
            let candidates = self.rules.overloads(&ty, name);
            if candidates.is_empty() {
                return None;
            }
            let (_, key) = self.graph.files[from.0]
                .facts
                .as_ref()?
                .first_arguments
                .get(&call.line)?
                .iter()
                .find(|(col, _)| *col == call.col)?;
            let arg = self.eval(from, *key, &mut 64, 0)?;
            let mut result = None;
            for &id in candidates {
                let sig = self.graph.files[id.0].facts.as_ref()?.returns.get(&id.1)?;
                let [param] = sig.parameters.as_slice() else {
                    continue;
                };
                let pattern = param.clone().with_origin(id.0);
                if !sig.generics.contains(&param.0)
                    && !sig.owner_generics.contains(&param.0)
                    && !self.rules.compatible(&pattern, &arg)
                {
                    if self.rules.declaration(&arg).is_none()
                        || self.rules.declaration(&pattern).is_none()
                    {
                        return None;
                    }
                    continue;
                }
                if result.replace(id).is_some() {
                    return None;
                }
            }
            result
        })
    }

    fn eval(&self, from: Id, key: Key, budget: &mut usize, depth: u8) -> Option<Ty> {
        if depth >= 32 {
            return None;
        }
        *budget = budget.checked_sub(1)?;
        {
            let mut cache = self.cache.borrow_mut();
            cache.enter(from);
            if let Some(found) = cache.values.get(&key) {
                return found.clone();
            }
            cache.values.insert(key, None);
        }
        let pending = self.cache.borrow().pending.len();
        let value = self
            .evaluate(from, key, budget, depth)
            .filter(|v| v.size() <= 128);
        let mut cache = self.cache.borrow_mut();
        if value.is_some() && pending == cache.pending.len() && cache.values.len() <= 2048 {
            cache.values.insert(key, value.clone());
        } else {
            cache.values.remove(&key);
        }
        value
    }
    fn evaluate(&self, from: Id, key: Key, budget: &mut usize, depth: u8) -> Option<Ty> {
        let module = &self.graph.files[from.0];
        let expr = module.facts.as_ref()?.expressions.get(key as usize)?;
        let mut eval = |k| self.eval(from, k, budget, depth + 1);
        let value = match expr {
            Expr::Constrained(input, site, pos) => {
                let mut ty = eval(*input)?;
                if ty.incomplete()
                    && let Some(expected) = self.argument_type(from, *site, *pos, budget, depth)
                    && let Some(expected) = expand_alias(self.graph, self.rules.as_ref(), expected)
                    && ty.accepts(&expected, self.rules.as_ref())
                {
                    ty = expected;
                }
                Some(ty)
            }
            Expr::Borrow(key, _) => eval(*key),
            Expr::Callback {
                call,
                argument,
                parameter,
            } => {
                let Expr::Invoke {
                    site,
                    object,
                    args,
                    types,
                } = module.facts.as_ref()?.expressions.get(*call as usize)?
                else {
                    return None;
                };
                let c = self.call_at(from, *site)?;
                let receiver = object.and_then(&mut eval);
                let id =
                    c.to.or_else(|| self.rules.site_method(from, receiver.as_ref()?, c))?;
                let param = self.graph.files[id.0]
                    .facts
                    .as_ref()?
                    .callbacks
                    .get(&id.1)?
                    .get(argument)?
                    .get(*parameter)?;
                let mut env = Bindings::new();
                if let Some(sig) = self.graph.files[id.0].facts.as_ref()?.returns.get(&id.1) {
                    env = sig.substitutions(
                        (from.0, id.0),
                        receiver.as_ref().map(|r| self.rules.deref(r)),
                        types,
                        args,
                        Some(*argument),
                        eval,
                    )?;
                } else if let Some(r) = receiver {
                    env.insert("Self".into(), self.rules.deref(&r).clone());
                }
                param.instantiate(id.0, &env, &mut 64)
            }
            Expr::CallbackOutput(line, col) => {
                let call = self
                    .graph
                    .function(from)
                    .calls
                    .iter()
                    .find(|c| c.callback && (c.line, c.col) == (*line, *col))?;
                let Some(target) = call.to else {
                    self.cache.borrow_mut().pending.push((*line, *col));
                    return None;
                };
                let sig = self.graph.files[target.0]
                    .facts
                    .as_ref()?
                    .returns
                    .get(&target.1)?;
                let mut env = Bindings::new();
                for name in sig.generics.iter().chain(&sig.owner_generics) {
                    env.insert(name.clone(), Ty::default());
                }
                if let Some(owner) = &sig.owner {
                    env.insert("Self".into(), owner.instantiate(target.0, &env, &mut 64)?);
                }
                sig.output.instantiate(target.0, &env, &mut 64)
            }
            Expr::Join(a, b) => {
                let left = eval(*a)?;
                let right = eval(*b)?;
                self.rules.compatible(&left, &right).then_some(left)
            }
            Expr::Project(k, op) => {
                let value = eval(*k)?;
                if matches!(
                    module.facts.as_ref()?.expressions.get(*k as usize),
                    Some(Expr::Borrow(..))
                ) {
                    self.rules.borrowed_projection(&value, op)
                } else {
                    self.rules.project(&value, op)
                }
            }
            Expr::Sequence(container, keys) => {
                let (first, rest) = keys.split_first()?;
                let item = eval(*first)?;
                for k in rest {
                    if eval(*k)? != item {
                        return None;
                    }
                }
                Some(Ty(container.clone(), vec![item], from.0))
            }
            Expr::Variant(k, base, case, field) => {
                let label = if base == "Self" {
                    self.graph.method_owner(from)
                } else {
                    base.as_str()
                };
                let expected = expand_alias(
                    self.graph,
                    self.rules.as_ref(),
                    Ty::named(label).with_origin(from.0),
                )?;
                let (file, owner) = self.rules.declaration(&expected)?;
                let source = eval(*k).unwrap_or(expected);
                let ty = self.rules.deref(&source);
                if let Some(actual) = self.rules.declaration(ty)
                    && actual != (file, owner.clone())
                {
                    return None;
                }
                let variants = self.graph.files[file]
                    .facts
                    .as_ref()?
                    .variants
                    .get(&owner)?;
                if variants.parameters.len() != ty.1.len() {
                    return None;
                }
                let env = variants
                    .parameters
                    .iter()
                    .cloned()
                    .zip(ty.1.iter().cloned())
                    .collect();
                variants
                    .cases
                    .get(case)?
                    .get(field)?
                    .instantiate(file, &env, &mut 64)
            }
            Expr::Associated(owner, name) => self.rules.associated(from.0, owner, name),
            Expr::Unit(name) => {
                let ty = Ty::named(name).with_origin(from.0);
                let (file, key) = self.rules.declaration(&ty)?;
                self.graph.files[file]
                    .facts
                    .as_ref()?
                    .units
                    .contains(&key)
                    .then_some(ty)
            }
            Expr::Imported(source, name) => self.rules.imported(from.0, source, name),
            Expr::Known(ty) => {
                let mut env = Bindings::new();
                let owner = module
                    .facts
                    .as_ref()?
                    .generic_owners
                    .get(&from.1)
                    .unwrap_or(&self.graph.function(from).owner);
                if !owner.is_empty() {
                    env.insert("Self".into(), Ty::named(owner).with_origin(from.0));
                }
                ty.instantiate(from.0, &env, &mut 64)
            }
            Expr::Tuple(items) => Some(Ty(
                "()".into(),
                items.iter().map(|k| eval(*k)).collect::<Option<_>>()?,
                from.0,
            )),
            Expr::Element(k, n, len) => {
                if let Expr::Tuple(parts) = module.facts.as_ref()?.expressions.get(*k as usize)? {
                    if parts.len() != *len {
                        return None;
                    }
                    return eval(*parts.get(*n)?);
                }
                let ty = eval(*k)?;
                if ty.0 != "()" || ty.1.len() != *len {
                    return None;
                }
                ty.1.get(*n).cloned()
            }
            Expr::Propagate(k) => self.rules.propagate(&eval(*k)?),
            Expr::Field(k, name) | Expr::PatternField(k, name, _) => {
                if let Expr::Tuple(parts) = module.facts.as_ref()?.expressions.get(*k as usize)? {
                    return eval(*parts.get(name.parse::<usize>().ok()?)?);
                }
                let ty = eval(*k).or_else(|| {
                    let Expr::PatternField(_, _, owner) = expr else {
                        return None;
                    };
                    let name = if owner == "Self" {
                        self.graph.method_owner(from)
                    } else {
                        owner
                    };
                    Some(Ty::named(name).with_origin(from.0))
                })?;
                let ty = self.rules.deref(&ty);
                if ty.0 == "()" {
                    return ty.1.get(name.parse::<usize>().ok()?).cloned();
                }
                let (file, owner) = self.rules.field_declaration(ty, name)?;
                let facts = self.graph.files[file].facts.as_ref()?;
                let (vars, fields) = facts.fields.get(&owner)?;
                let env = vars.iter().cloned().zip(ty.1.iter().cloned()).collect();
                if let Some(field) = fields.get(name) {
                    field.instantiate(file, &env, &mut 64)
                } else {
                    let base = facts
                        .field_bases
                        .get(&owner)?
                        .instantiate(file, &env, &mut 64)?;
                    let (file, label) = self.rules.declaration(&base)?;
                    let (params, fields) =
                        self.graph.files[file].facts.as_ref()?.fields.get(&label)?;
                    let env = params.iter().cloned().zip(base.1).collect();
                    fields.get(name)?.instantiate(file, &env, &mut 64)
                }
            }
            Expr::Invoke {
                site,
                object,
                args,
                types,
            } => {
                let call = self.call_at(from, *site)?;
                let receiver = object.and_then(&mut eval);
                let target = call
                    .to
                    .or_else(|| self.rules.site_method(from, receiver.as_ref()?, call));
                let Some(id) = target else {
                    let arg = if object.is_none() || self.rules.uses_argument(&call.name) {
                        args.first().copied().flatten().and_then(eval)
                    } else {
                        None
                    };
                    return self
                        .rules
                        .intrinsic(from.0, call, receiver.as_ref(), arg, types);
                };
                let sig = self.graph.files[id.0].facts.as_ref()?.returns.get(&id.1)?;
                let receiver = receiver
                    .as_ref()
                    .filter(|_| self.graph.function(id).name == call.name)
                    .map(|r| self.rules.deref(r));
                let env = sig.substitutions((from.0, id.0), receiver, types, args, None, eval)?;
                sig.output.instantiate(id.0, &env, &mut 64)
            }
        }?;
        // Preserve the origin of arguments across module boundaries. Limit both
        // cycles and fan-out when an alias repeats a generic parameter.
        expand_alias(self.graph, self.rules.as_ref(), value)
    }
}
pub(super) fn expand_alias(graph: &Graph, rules: &dyn Rules, value: Ty) -> Option<Ty> {
    let mut ty = value;
    let mut room = 64;
    for _ in 0..12 {
        rules.fill_defaults(&mut ty, &mut room)?;
        let Some((file, name)) = rules.alias_origin(&ty) else {
            return Some(ty);
        };
        let Some(facts) = graph.files[file].facts.as_ref() else {
            return Some(ty);
        };
        let Some(alias) = facts.aliases.get(&name) else {
            return Some(ty);
        };
        let mut env = Bindings::new();
        if let Some(parameters) = facts.alias_parameters.get(&name) {
            if parameters.len() != ty.1.len() {
                return None;
            }
            env.extend(parameters.iter().cloned().zip(ty.1));
        }
        ty = alias.instantiate(file, &env, &mut room)?;
    }
    None
}
impl Ty {
    pub fn with_origin(mut self, file: usize) -> Self {
        self.2 = file;
        self
    }
}

/// C3 for frontends with ordered multiple inheritance. A missing external
/// parent remains an opaque entry. Never search through it for a method.
pub(super) fn linearize<T: Clone + Eq + std::hash::Hash>(
    root: T,
    parents: impl Fn(&T) -> Option<Vec<T>>,
) -> Option<Vec<T>> {
    fn visit<T: Clone + Eq + std::hash::Hash>(
        node: T,
        parents: &impl Fn(&T) -> Option<Vec<T>>,
        memo: &mut HashMap<T, Option<Vec<T>>>,
    ) -> Option<Vec<T>> {
        if let Some(done) = memo.get(&node) {
            return done.clone();
        }
        if memo.len() >= 64 {
            return None;
        }
        memo.insert(node.clone(), None);
        let bases = parents(&node)?;
        let mut seqs = Vec::new();
        for base in &bases {
            seqs.push(visit(base.clone(), parents, memo)?)
        }
        seqs.push(bases);
        let mut order = vec![node.clone()];
        while seqs.iter().any(|s| !s.is_empty()) {
            let head = seqs
                .iter()
                .filter_map(|s| s.first())
                .find(|x| seqs.iter().all(|s| !s.iter().skip(1).any(|v| v == *x)))?
                .clone();
            for seq in &mut seqs {
                if seq.first() == Some(&head) {
                    seq.remove(0);
                }
            }
            order.push(head);
        }
        memo.insert(node, Some(order.clone()));
        Some(order)
    }
    visit(root, &parents, &mut HashMap::new())
}

/// A preorder traversal needs only the active scopes to associate mutations
/// with declarations. Keep historical bindings for deferred expression queries.
pub(super) struct ScopeIndex<'a, T> {
    active: Vec<(T, usize, Option<T>)>,
    declarations: HashMap<usize, HashMap<&'a str, T>>,
    cache: HashMap<&'a str, Option<T>>,
    writes: HashMap<usize, Vec<T>>,
}
impl<T> Default for ScopeIndex<'_, T> {
    fn default() -> Self {
        Self {
            active: vec![],
            declarations: HashMap::new(),
            cache: HashMap::new(),
            writes: HashMap::new(),
        }
    }
}
impl<'a, T: Copy> ScopeIndex<'a, T> {
    pub fn advance(&mut self, start: usize) {
        while self.active.last().is_some_and(|s| s.1 <= start) {
            self.active.pop();
            self.cache.clear();
        }
    }
    pub fn scopes(&self) -> impl Iterator<Item = T> + '_ {
        self.active.iter().rev().map(|s| s.0)
    }
    pub fn enter(&mut self, id: T, end: usize, shadow: Option<T>) {
        self.active.push((id, end, shadow));
        self.cache.clear();
    }
    pub fn declare(&mut self, scope: usize, name: &'a str, value: T) {
        self.declarations
            .entry(scope)
            .or_default()
            .insert(name, value);
        self.cache.remove(name);
    }
    pub fn get(&self, scope: usize, name: &str) -> Option<T> {
        self.declarations.get(&scope)?.get(name).copied()
    }
    pub fn assign(
        &mut self,
        name: &'a str,
        site: T,
        shadows: impl Fn(T) -> bool,
        id: impl Fn(T) -> usize,
    ) {
        let decl = *self.cache.entry(name).or_insert_with(|| {
            for &(scope, _, guard) in self.active.iter().rev() {
                if guard.is_some_and(&shadows) {
                    return None;
                }
                if let Some(v) = self.declarations.get(&id(scope)).and_then(|m| m.get(name)) {
                    return Some(*v);
                }
            }
            None
        });
        if let Some(v) = decl {
            self.writes.entry(id(v)).or_default().push(site);
        }
    }
    pub fn last_write(&self, id: usize, visible: impl Fn(&T) -> bool) -> Option<T> {
        self.writes.get(&id)?.iter().rev().copied().find(visible)
    }
}

/// Only structured facts cross a language boundary. Never persist raw literals.
#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct Fragment<T> {
    pub origin: (usize, usize),
    pub facts: T,
}
