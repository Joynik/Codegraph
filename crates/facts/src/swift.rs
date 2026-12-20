use super::*;
#[derive(Default, Clone, Serialize, Deserialize)]
pub struct Data {
    pub targets: Vec<Build>,
    pub imports: Vec<String>,
    pub properties: Vec<usize>,
    pub params: Vec<Vec<Parameter>>,
    #[serde(deserialize_with = "deserialize_calls")]
    pub calls: BTreeMap<u64, Arguments>,
    pub parents: BTreeMap<String, Vec<String>>,
}
#[derive(Clone, Default, Serialize, Deserialize)]
pub struct Build {
    pub name: String,
    pub roots: Vec<PathBuf>,
    pub dependencies: Vec<String>,
}
#[derive(Clone, Serialize, Deserialize)]
pub struct Parameter(pub String, pub String, pub bool);
#[derive(Clone, Default, Serialize, Deserialize)]
pub struct Arguments(pub Vec<(String, String)>);

// Flattened JSON records expose object keys as strings even for integer maps.
// Decode entries directly to avoid building a second map for large files.
fn deserialize_calls<'de, D: serde::Deserializer<'de>>(
    d: D,
) -> Result<BTreeMap<u64, Arguments>, D::Error> {
    struct Calls;
    impl<'de> serde::de::Visitor<'de> for Calls {
        type Value = BTreeMap<u64, Arguments>;
        fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("Swift arguments keyed by source position")
        }
        fn visit_map<M: serde::de::MapAccess<'de>>(
            self,
            mut map: M,
        ) -> Result<Self::Value, M::Error> {
            let mut calls = BTreeMap::new();
            while let Some(key) = map.next_key::<String>()? {
                let position = key.parse().map_err(serde::de::Error::custom)?;
                calls.insert(position, map.next_value()?);
            }
            Ok(calls)
        }
    }
    d.deserialize_map(Calls)
}
