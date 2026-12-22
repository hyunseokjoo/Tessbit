use super::Result;
use serde::{Deserialize, Deserializer, Serialize, Serializer, de, ser::SerializeMap};
use serde_json::{Value, value::RawValue};
use std::{fmt, fs, io::Write, path::Path};

#[derive(Default)]
pub(super) struct Ordered(Vec<(String, Box<RawValue>)>);

impl<'de> Deserialize<'de> for Ordered {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> std::result::Result<Self, D::Error> {
        struct Visitor;
        impl<'de> de::Visitor<'de> for Visitor {
            type Value = Ordered;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("an object with unique keys")
            }
            fn visit_map<A: de::MapAccess<'de>>(
                self,
                mut map: A,
            ) -> std::result::Result<Ordered, A::Error> {
                let mut fields: Vec<(String, Box<RawValue>)> = Vec::new();
                while let Some((key, value)) = map.next_entry::<String, Box<RawValue>>()? {
                    if fields.iter().any(|(k, _)| *k == key) {
                        return Err(de::Error::custom(format!("duplicate key {key:?}")));
                    }
                    fields.push((key, value));
                }
                Ok(Ordered(fields))
            }
        }
        deserializer.deserialize_map(Visitor)
    }
}

impl Serialize for Ordered {
    fn serialize<S: Serializer>(&self, serializer: S) -> std::result::Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(Some(self.0.len()))?;
        for (key, value) in &self.0 {
            map.serialize_entry(key, value)?;
        }
        map.end()
    }
}

impl Ordered {
    fn get(&self, key: &str) -> Option<&RawValue> {
        self.0.iter().find(|(k, _)| k == key).map(|(_, v)| &**v)
    }

    fn set(&mut self, key: &str, value: Box<RawValue>) {
        match self.0.iter_mut().find(|(k, _)| k == key) {
            Some((_, slot)) => *slot = value,
            None => self.0.push((key.to_owned(), value)),
        }
    }

    fn remove(&mut self, key: &str) {
        self.0.retain(|(k, _)| k != key);
    }

    fn object(&self, key: &str) -> Result<Ordered> {
        self.get(key).map_or(Ok(Ordered::default()), |raw| {
            serde_json::from_str(raw.get()).map_err(|_| format!("`{key}` is not an object").into())
        })
    }
}

pub(super) fn raw(value: &impl Serialize) -> Result<Box<RawValue>> {
    Ok(serde_json::value::to_raw_value(value)?)
}

pub(super) fn array(root: &Ordered, (outer, inner): (&str, &str)) -> Result<Vec<Box<RawValue>>> {
    root.object(outer)?
        .get(inner)
        .map_or(Ok(Vec::new()), |raw| {
            serde_json::from_str(raw.get())
                .map_err(|_| format!("`{outer}.{inner}` is not an array").into())
        })
}

pub(super) fn set_array(
    root: &mut Ordered,
    (outer, inner): (&str, &str),
    items: &[Box<RawValue>],
) -> Result<()> {
    let mut object = root.object(outer)?;
    if items.is_empty() {
        object.remove(inner);
    } else {
        object.set(inner, raw(&items)?);
    }
    if object.0.is_empty() {
        root.remove(outer);
    } else {
        root.set(outer, raw(&object)?);
    }
    Ok(())
}

pub(super) fn same(raw: &RawValue, value: &Value) -> bool {
    serde_json::from_str::<Value>(raw.get()).is_ok_and(|parsed| parsed == *value)
}

pub(super) fn read_settings(path: &Path) -> Result<Ordered> {
    match fs::read(path) {
        Ok(bytes) => serde_json::from_slice(&bytes)
            .map_err(|err| format!("{} is not a JSON object: {err}", path.display()).into()),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(Ordered::default()),
        Err(err) => Err(err.into()),
    }
}

pub(super) fn write_atomically(path: &Path, bytes: &[u8]) -> Result<()> {
    let path = fs::canonicalize(path).unwrap_or_else(|_| path.to_owned());
    let dir = path.parent().ok_or("settings path has no parent")?;
    fs::create_dir_all(dir)?;
    let name = path.file_name().ok_or("settings path has no file name")?;
    let temp = dir.join(format!(
        ".{}.tessbit-{}",
        name.to_string_lossy(),
        std::process::id()
    ));
    let result = (|| -> Result<()> {
        let mut options = fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
            let mode = fs::metadata(&path).map_or(0o600, |m| m.permissions().mode() & 0o7777);
            options.mode(mode);
        }
        let mut file = options.open(&temp)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        fs::rename(&temp, &path)?;
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temp);
    }
    result
}

fn reindent(json: &str, depth: usize) -> String {
    let mut out = String::new();
    let mut depth = depth;
    let mut chars = json.chars().peekable();
    let newline = |out: &mut String, depth: usize| {
        out.push('\n');
        out.push_str(&"  ".repeat(depth));
    };
    while let Some(c) = chars.next() {
        match c {
            '"' => {
                out.push(c);
                while let Some(c) = chars.next() {
                    out.push(c);
                    match c {
                        '\\' => out.extend(chars.next()),
                        '"' => break,
                        _ => {}
                    }
                }
            }
            '{' | '[' => {
                out.push(c);
                while chars.peek().is_some_and(|c| c.is_ascii_whitespace()) {
                    chars.next();
                }
                if matches!(chars.peek(), Some('}' | ']')) {
                    out.extend(chars.next());
                } else {
                    depth += 1;
                    newline(&mut out, depth);
                }
            }
            '}' | ']' => {
                depth -= 1;
                newline(&mut out, depth);
                out.push(c);
            }
            ',' => {
                out.push(c);
                newline(&mut out, depth);
            }
            ':' => out.push_str(": "),
            c if c.is_ascii_whitespace() => {}
            c => out.push(c),
        }
    }
    out
}

pub(super) fn serialize(root: &Ordered, sections: &[(&str, &str)]) -> Result<Vec<u8>> {
    let mut out = String::from("{");
    for (index, (key, value)) in root.0.iter().enumerate() {
        let text = if sections.iter().any(|(outer, _)| outer == key) {
            reindent(value.get(), 1)
        } else {
            value.get().to_owned()
        };
        out += if index == 0 { "\n  " } else { ",\n  " };
        out += &serde_json::to_string(key)?;
        out += ": ";
        out += &text;
    }
    out += if root.0.is_empty() { "}\n" } else { "\n}\n" };
    Ok(out.into_bytes())
}

#[cfg(test)]
mod tests {
    #[test]
    fn reindent_keeps_every_token() {
        let input = r#"{"b":[1e2,{},[],"a\"},:[x"],"a":{"z":null}}"#;
        let output = super::reindent(input, 0);
        assert_eq!(
            output,
            "{\n  \"b\": [\n    1e2,\n    {},\n    [],\n    \"a\\\"},:[x\"\n  ],\n  \"a\": {\n    \"z\": null\n  }\n}"
        );
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&output).unwrap(),
            serde_json::from_str::<serde_json::Value>(input).unwrap()
        );
    }
}
