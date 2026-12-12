use super::{PiglogError, PiglogJson, failure};
use serde::{
    Deserialize, Deserializer,
    de::{self, DeserializeSeed, MapAccess, SeqAccess, Visitor},
};
use serde_json::value::RawValue;
use std::{collections::BTreeMap, fmt};

struct Budget<'a> {
    nodes: usize,
    text: usize,
    cancelled: &'a dyn Fn() -> bool,
    failed: Option<PiglogError>,
}
impl Budget<'_> {
    fn node(&mut self, depth: usize) -> Result<(), PiglogError> {
        if (self.cancelled)() {
            return Err(failure(
                "IMPORT_CANCELLED",
                "Piglog metadata parsing cancelled",
            ));
        }
        self.nodes += 1;
        if depth > 64 || self.nodes > 250_000 {
            return Err(failure(
                "PIGLOG_LIMIT",
                "Metadata nesting or node limit exceeded",
            ));
        }
        Ok(())
    }
    fn text(&mut self, value: &str) -> Result<(), PiglogError> {
        self.text += value.len();
        if self.text > 16 * 1024 * 1024 {
            Err(failure("PIGLOG_LIMIT", "Metadata text limit exceeded"))
        } else {
            Ok(())
        }
    }
    fn error<E: de::Error>(&mut self, error: PiglogError) -> E {
        self.failed = Some(error);
        E::custom("bounded Piglog metadata rejected")
    }
}
struct Child<'a, 'b> {
    budget: &'a mut Budget<'b>,
    depth: usize,
}
impl<'de> DeserializeSeed<'de> for Child<'_, '_> {
    type Value = PiglogJson;
    fn deserialize<D: Deserializer<'de>>(self, deserializer: D) -> Result<Self::Value, D::Error> {
        let raw = <&RawValue>::deserialize(deserializer)?;
        parse(raw.get(), self.budget, self.depth).map_err(|error| self.budget.error(error))
    }
}
struct Object<'a, 'b> {
    budget: &'a mut Budget<'b>,
    depth: usize,
}
impl<'de> Visitor<'de> for Object<'_, '_> {
    type Value = PiglogJson;
    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Piglog metadata object")
    }
    fn visit_map<A: MapAccess<'de>>(self, mut source: A) -> Result<Self::Value, A::Error> {
        let mut result = BTreeMap::new();
        while let Some(key) = source.next_key::<String>()? {
            self.budget
                .node(self.depth + 1)
                .map_err(|e| self.budget.error(e))?;
            self.budget.text(&key).map_err(|e| self.budget.error(e))?;
            if result.contains_key(&key) {
                return Err(self
                    .budget
                    .error(failure("PIGLOG_JSON", "Duplicate manifest object key")));
            }
            let value = source.next_value_seed(Child {
                budget: self.budget,
                depth: self.depth + 1,
            })?;
            result.insert(key, value);
        }
        Ok(PiglogJson::Object(result))
    }
}
struct Array<'a, 'b> {
    budget: &'a mut Budget<'b>,
    depth: usize,
}
impl<'de> Visitor<'de> for Array<'_, '_> {
    type Value = PiglogJson;
    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Piglog metadata array")
    }
    fn visit_seq<A: SeqAccess<'de>>(self, mut source: A) -> Result<Self::Value, A::Error> {
        let mut result = Vec::new();
        while let Some(value) = source.next_element_seed(Child {
            budget: self.budget,
            depth: self.depth + 1,
        })? {
            result.push(value);
        }
        Ok(PiglogJson::Array(result))
    }
}
fn parse(raw: &str, budget: &mut Budget<'_>, depth: usize) -> Result<PiglogJson, PiglogError> {
    budget.node(depth)?;
    match raw.as_bytes().first() {
        Some(b'{') => {
            let mut parser = serde_json::Deserializer::from_str(raw);
            let result = parser.deserialize_map(Object { budget, depth });
            result.map_err(|_| {
                budget
                    .failed
                    .take()
                    .unwrap_or_else(|| failure("PIGLOG_JSON", "Invalid UTF-8 JSON object"))
            })
        }
        Some(b'[') => {
            let mut parser = serde_json::Deserializer::from_str(raw);
            let result = parser.deserialize_seq(Array { budget, depth });
            result.map_err(|_| {
                budget
                    .failed
                    .take()
                    .unwrap_or_else(|| failure("PIGLOG_JSON", "Invalid UTF-8 JSON array"))
            })
        }
        Some(b'"') => {
            let value = serde_json::from_str::<String>(raw)
                .map_err(|_| failure("PIGLOG_JSON", "Invalid JSON string or Unicode escape"))?;
            budget.text(&value)?;
            Ok(PiglogJson::String(value))
        }
        Some(b't') => Ok(PiglogJson::Bool(true)),
        Some(b'f') => Ok(PiglogJson::Bool(false)),
        Some(b'n') => Ok(PiglogJson::Null),
        Some(b'-' | b'0'..=b'9') => {
            if raw.contains(['.', 'e', 'E']) {
                if !raw.parse::<f64>().is_ok_and(f64::is_finite) {
                    return Err(failure(
                        "PIGLOG_METADATA",
                        "Metadata floating-point value is not finite",
                    ));
                }
            } else {
                const MAX: &str = "115792089237316195423570985008687907853269984665640564039457584007913129639935";
                let digits = raw.strip_prefix('-').unwrap_or(raw);
                if digits.len() > MAX.len() || (digits.len() == MAX.len() && digits > MAX) {
                    return Err(failure("PIGLOG_LIMIT", "Metadata integer exceeds256bits"));
                }
            }
            Ok(PiglogJson::Number(raw.into()))
        }
        _ => Err(failure("PIGLOG_JSON", "Unsupported JSON token")),
    }
}
pub(super) fn read(raw: &[u8], cancelled: &dyn Fn() -> bool) -> Result<PiglogJson, PiglogError> {
    let token = serde_json::from_slice::<&RawValue>(raw)
        .map_err(|_| failure("PIGLOG_JSON", "Invalid bounded UTF-8 JSON"))?;
    parse(
        token.get(),
        &mut Budget {
            nodes: 0,
            text: 0,
            cancelled,
            failed: None,
        },
        0,
    )
}
