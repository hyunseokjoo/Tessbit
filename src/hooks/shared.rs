use serde::{Deserialize, Deserializer, de};
use serde_json::value::RawValue;
use std::{
    collections::BTreeMap,
    fmt,
    io::{self, Read},
    path::Path,
};

pub(crate) const MAX_EVENT_BYTES: u64 = 8 * 1024 * 1024;

pub(crate) struct Object(pub(crate) BTreeMap<String, Box<RawValue>>);

impl<'de> Deserialize<'de> for Object {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Visitor;
        impl<'de> de::Visitor<'de> for Visitor {
            type Value = Object;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("an object with unique keys")
            }

            fn visit_map<A: de::MapAccess<'de>>(self, mut map: A) -> Result<Object, A::Error> {
                let mut fields = BTreeMap::new();
                while let Some((key, value)) = map.next_entry::<String, Box<RawValue>>()? {
                    if fields.insert(key, value).is_some() {
                        return Err(de::Error::custom("duplicate field"));
                    }
                }
                Ok(Object(fields))
            }
        }
        deserializer.deserialize_map(Visitor)
    }
}

impl Object {
    pub(crate) fn field<T: serde::de::DeserializeOwned>(&self, key: &str) -> Option<T> {
        serde_json::from_str(self.0.get(key)?.get()).ok()
    }
}

pub(crate) fn read(mut input: impl Read) -> io::Result<Option<Vec<u8>>> {
    let mut bytes = Vec::new();
    input
        .by_ref()
        .take(MAX_EVENT_BYTES + 1)
        .read_to_end(&mut bytes)?;
    Ok((bytes.len() as u64 <= MAX_EVENT_BYTES).then_some(bytes))
}

pub(crate) fn bash_event(bytes: &[u8], name: &str) -> Option<Object> {
    let event: Object = serde_json::from_slice(bytes).ok()?;
    (event.field::<String>("hook_event_name")? == name
        && event.field::<String>("tool_name")? == "Bash")
        .then_some(event)
}

pub(crate) fn shell_path(exe: &Path) -> Option<String> {
    Some(quote(exe.to_str()?))
}

pub(crate) fn quote(word: &str) -> String {
    if !word.is_empty()
        && word
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "_./+-@%:,".contains(c))
    {
        word.to_owned()
    } else {
        format!("'{}'", word.replace('\'', r"'\''"))
    }
}

pub(crate) fn session(event: &Object) -> Option<String> {
    let valid = |id: &str| {
        !id.is_empty()
            && id.len() <= 128
            && id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
    };
    let id = event.field::<String>("session_id").filter(|id| valid(id))?;
    match event.0.get("agent_id") {
        None => Some(id),
        Some(_) => {
            let agent = event.field::<String>("agent_id").filter(|a| valid(a))?;
            Some(format!("{id}/{agent}"))
        }
    }
}
