use super::*;
#[derive(Clone, Copy, Debug, serde::Deserialize, serde::Serialize, PartialEq, Eq)]
pub(crate) enum Adapter {
    #[serde(rename = "rust-analyzer")]
    RustAnalyzer,
    #[serde(skip)]
    Generic,
}
impl Adapter {
    pub fn waits_for_status(self) -> bool {
        self == Self::RustAnalyzer
    }
    pub fn options(self) -> Value {
        if self == Self::RustAnalyzer {
            json!({"checkOnSave":false,"cargo":{"buildScripts":{"enable":false}},"procMacro":{"enable":false}})
        } else {
            Value::Null
        }
    }
}

// A successful empty response is final. Only unavailability or a missing
// operation permits advancing to another candidate.
pub(crate) fn select<T, U>(ordered: &[T], mut connect: impl FnMut(&T) -> Result<U>) -> Result<U> {
    let mut last = anyhow::anyhow!("no compatible server");
    for id in ordered {
        match connect(id) {
            Ok(server) => return Ok(server),
            Err(error) => last = error,
        }
    }
    Err(last)
}
#[test]
fn selection_stops_at_first_capable_server_even_for_empty_results() {
    let mut tried = Vec::new();
    let answer = select(&["absent", "unsupported", "second", "unused"], |id| {
        tried.push(*id);
        match *id {
            "absent" => bail!("not found"),
            "unsupported" => bail!("no definition provider"),
            _ => Ok(Vec::<String>::new()),
        }
    });
    assert_eq!(tried, ["absent", "unsupported", "second"]);
    assert!(answer.unwrap().is_empty());
}
