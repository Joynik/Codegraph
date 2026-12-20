use super::*;
use codegraph_model::swift::Build;
#[derive(Default)]
pub struct Map {
    pub units: HashMap<usize, Vec<usize>>,
    pub files: HashMap<usize, usize>,
    pub builds: Vec<Build>,
    pub projects: Vec<usize>,
    pub types: HashMap<String, Vec<usize>>,
}
impl Map {
    pub fn visible(&self, from: usize, to: usize, imports: &[String]) -> Option<bool> {
        if let (Some(left), Some(right)) = (self.units.get(&from), self.units.get(&to)) {
            return Some(left.iter().any(|id| right.binary_search(id).is_ok()));
        }
        let a = self.files.get(&from);
        let b = self.files.get(&to);
        match (a, b) {
            (None, None) => None,
            (Some(a), Some(b)) => {
                let dest = &self.builds[*b].name;
                Some(
                    a == b
                        || self.projects[*a] == self.projects[*b]
                            && self.builds[*a].dependencies.contains(dest)
                            && imports.contains(dest),
                )
            }
            _ => Some(false),
        }
    }
}
