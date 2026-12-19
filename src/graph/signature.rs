//! Structural overload selection. A frontend normalizes labels and literal
//! types. A tie is unresolved even when one candidate is in the caller file.
use super::*;
#[derive(Clone, Serialize, Deserialize)]
pub(super) struct Parameter(pub String, pub String, pub bool);
#[derive(Clone, Default, Serialize, Deserialize)]
pub(super) struct Arguments(pub Vec<(String, String)>);

impl Arguments {
    pub fn score(&self, parameters: &[Parameter]) -> Option<usize> {
        let mut next = 0;
        let mut score = 0;
        for (label, actual) in &self.0 {
            loop {
                let Parameter(name, expected, optional) = parameters.get(next)?;
                if expected.ends_with("...") && label.is_empty() && name.is_empty() {
                    break;
                }
                next += 1;
                if label == "<closure>" {
                    if expected.contains("->") {
                        score += 2;
                    } else if *optional {
                        continue;
                    } else if matches!(
                        expected.as_str(),
                        "String" | "Bool" | "Int" | "Float" | "Double" | "CGFloat"
                    ) {
                        return None;
                    }
                }
                if name != label && label != "<closure>" {
                    if *optional {
                        continue;
                    }
                    return None;
                }
                if actual == "<integer-literal>" {
                    match expected.as_str() {
                        "Int" => score += 2,
                        "Double" | "Float" | "CGFloat" => score += 1,
                        "Bool" | "String" => return None,
                        _ => {}
                    }
                } else if !actual.is_empty() && actual == expected {
                    score += 2
                } else if matches!(actual.as_str(), "String" | "Int" | "Bool" | "Double")
                    && matches!(expected.as_str(), "String" | "Int" | "Bool" | "Double")
                {
                    return None;
                }
                break;
            }
        }
        parameters[next..]
            .iter()
            .all(|p| p.2 || p.1.ends_with("..."))
            .then_some(score + usize::from(parameters.len() == self.0.len()))
    }
}
pub(super) fn best(candidates: impl Iterator<Item = (Id, usize)>) -> Option<Id> {
    let mut hit = None;
    let mut max = None;
    for (id, score) in candidates {
        if max.is_none_or(|v| score > v) {
            hit = Some(id);
            max = Some(score)
        } else if max == Some(score) {
            hit = None
        }
    }
    hit
}
