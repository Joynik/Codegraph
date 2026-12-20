use super::Relation;
pub(super) mod storage {
    use super::Relation;
    use serde::{Deserialize, Deserializer, Serializer};
    pub fn serialize<S: Serializer>(v: &[Relation], s: S) -> Result<S::Ok, S::Error> {
        s.collect_seq(
            v.iter()
                .map(|r| (&r.kind, &r.symbol, &r.detail, r.line, r.column)),
        )
    }
    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<Relation>, D::Error> {
        type Row = (String, String, String, usize, usize);
        let rows = Vec::<Row>::deserialize(d)?;
        Ok(rows
            .into_iter()
            .map(|(kind, symbol, detail, line, column)| Relation {
                kind,
                symbol,
                detail,
                line,
                column,
            })
            .collect())
    }
}
