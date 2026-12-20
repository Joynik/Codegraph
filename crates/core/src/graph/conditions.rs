//! Conditions on declarations. Unknown settings cannot break a tie.
use super::*;

#[derive(Clone, Serialize, Deserialize)]
pub(super) enum Condition {
    Flag(String, String),
    Not(Box<Condition>),
    All(Vec<Condition>),
    Any(Vec<Condition>),
    Unknown,
}
impl Condition {
    pub fn evaluate(&self, flag: &impl Fn(&str, &str) -> Option<bool>) -> Option<bool> {
        match self {
            Self::Flag(k, v) => flag(k, v),
            Self::Not(inner) => inner.evaluate(flag).map(|v| !v),
            Self::All(items) | Self::Any(items) => {
                let all = matches!(self, Self::All(_));
                let mut result = Some(all);
                for item in items {
                    match item.evaluate(flag) {
                        Some(v) if v != all => return Some(v),
                        None => result = None,
                        _ => {}
                    }
                }
                result
            }
            Self::Unknown => None,
        }
    }
}
