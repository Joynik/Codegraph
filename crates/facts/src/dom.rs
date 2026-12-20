use super::*;
#[derive(Default, Clone)]
pub struct Order {
    pub previous: Option<usize>,
    pub before: usize,
    pub same_before: usize,
    pub has_next: bool,
    pub same_next: bool,
}
#[derive(Clone, Serialize, Deserialize)]
pub struct Element {
    #[serde(skip)]
    pub order: Order,
    #[serde(rename = "t")]
    pub tag: Box<str>,
    #[serde(rename = "a", default, skip_serializing_if = "Vec::is_empty")]
    pub tokens: Vec<Box<str>>,
    #[serde(rename = "p")]
    pub parent: Option<usize>,
    #[serde(rename = "s")]
    pub at: Pos,
}
/// Only structured facts cross a language boundary. Never persist raw literals.
#[derive(Clone, Serialize, Deserialize)]
pub struct Fragment<T> {
    pub origin: (usize, usize),
    pub facts: T,
}

pub type Pos = (usize, usize);
#[derive(Clone, Serialize, Deserialize)]
pub struct Transfer {
    pub at: Pos,
    pub source: String,
    pub host: String,
}
#[derive(Default, Clone, Serialize, Deserialize)]
pub struct Data {
    pub elements: Vec<Element>,
    pub rules: Vec<(String, Pos)>,
    pub queries: Vec<Query>,
    pub imports: Vec<String>,
    pub handlers: Vec<(Pos, String, String, Pos)>,
    pub functions: Vec<(String, Pos)>,
    pub creations: Vec<Creation>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub fragments: Vec<Fragment<Vec<Element>>>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub transfers: Vec<Transfer>,
}
#[derive(Clone, Serialize, Deserialize)]
pub struct Query {
    pub selector: String,
    pub all: bool,
    pub at: Pos,
    pub change: Option<(String, String)>,
    pub handler: Option<Pos>,
}
#[derive(Clone, Serialize, Deserialize)]
pub struct Creation {
    pub node: Element,
    pub host: Option<String>,
    pub actions: Vec<Query>,
}
