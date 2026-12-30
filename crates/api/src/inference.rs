use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};
pub type Key = u32;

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
pub struct LexicalScope<'a> {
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
pub struct Ty(pub String, pub Vec<Ty>, #[serde(skip)] pub usize);

impl Ty {
    /// Canonical type markers shared by producers and the evaluator.
    /// Wire spellings stay stable across cache generations.
    pub const OWNER: &'static str = "Self";
    pub const TUPLE: &'static str = "()";
    pub fn is_tuple(&self) -> bool {
        self.0 == Self::TUPLE
    }
    pub fn is_owner(name: &str) -> bool {
        name == Self::OWNER
    }

    pub fn incomplete(&self) -> bool {
        self.0.is_empty() || self.1.iter().any(Self::incomplete)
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
    pub fn size(&self) -> usize {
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

pub type Bindings = HashMap<String, Ty>;
#[derive(Clone, Serialize, Deserialize, Default)]
pub struct Signature {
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
pub enum Expr {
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
    /// The right operand may be unknown for receiver-defined operators.
    Binary(Key, String, Option<Key>),
    NamedCallback {
        call: Key,
        label: String,
        parameter: usize,
    },
}
#[derive(Default, Clone, Serialize, Deserialize)]
pub struct Variants {
    pub parameters: Vec<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub borrowed: BTreeMap<String, BTreeMap<String, u8>>,
    pub cases: BTreeMap<String, BTreeMap<String, Ty>>,
}
#[derive(Clone, Serialize, Deserialize)]
pub enum Expected {
    Nested(Box<Expected>, Vec<(String, usize)>),
    Explicit(Ty),
    Field(Ty, String),
    Argument(Key, usize),
}
#[derive(Default, Clone, Serialize, Deserialize)]
pub struct Facts {
    #[serde(default, skip_serializing_if = "Flow::empty")]
    pub flow: Flow,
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
    /// Named closure arguments belong to the resolved declaration, independent of argument order.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub callback_labels: BTreeMap<usize, BTreeMap<String, Vec<Ty>>>,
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

impl Signature {
    // Use the same constraints when inferring a return, callback parameter
    // or conversion destination. Omit the argument currently being solved.
    pub fn substitutions(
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
            env.insert(Ty::OWNER.into(), r.clone());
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
            env.insert(Ty::OWNER.into(), owner.instantiate(callee, &env, &mut 64)?);
        }
        Some(env)
    }
}

pub fn bind(pattern: &Ty, actual: &Ty, vars: &[String], env: &mut Bindings) -> Option<()> {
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

impl Ty {
    pub fn with_origin(mut self, file: usize) -> Self {
        self.2 = file;
        self
    }
}
#[derive(Default, Serialize, Deserialize, Clone)]
pub struct Flow {
    pub passes: Vec<Pass>,
    pub uses: Vec<(usize, usize, usize, String)>,
}
impl Flow {
    pub fn empty(&self) -> bool {
        self.passes.is_empty() && self.uses.is_empty()
    }
}
#[derive(Serialize, Deserialize, Clone)]
pub struct Pass {
    pub caller: usize,
    pub call: usize,
    pub slot: String,
    pub argument: Option<usize>,
    pub forwarded: Option<(usize, String)>,
}
