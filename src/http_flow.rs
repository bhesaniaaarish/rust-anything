//! Opt-in response bindings for sequential HTTP recordings.
use std::collections::{BTreeMap, BTreeSet};

use anyhow::{Context, Result, ensure};
use serde::Deserialize;
use serde_json::Value;
use toml_edit::{DocumentMut, Item, Table, value};

use super::{Req, Resp, percent_encode, table};

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Flow {
    pub expect_status: u16,
    #[serde(default)]
    pub capture: BTreeMap<String, String>,
    #[serde(default)]
    pub response_refs: BTreeMap<String, String>,
}

fn identifier(name: &str) -> bool {
    !name.is_empty()
        && name
            .bytes()
            .enumerate()
            .all(|(i, b)| b == b'_' || b.is_ascii_alphabetic() || (i > 0 && b.is_ascii_digit()))
}

fn check_pointer(pointer: &str) -> Result<()> {
    ensure!(
        pointer.starts_with('/'),
        "a response pointer must start with /"
    );
    let mut chars = pointer.chars();
    while let Some(c) = chars.next() {
        if c == '~' {
            ensure!(
                matches!(chars.next(), Some('0' | '1')),
                "invalid JSON pointer escape"
            );
        }
    }
    Ok(())
}

fn path_refs(path: &str) -> Result<Vec<(std::ops::Range<usize>, &str)>> {
    ensure!(
        path.starts_with('/') && !path.starts_with("//"),
        "flow path must be local"
    );
    let mut refs = Vec::new();
    let mut pos = 0;
    let query = path.find(['?', '#']).unwrap_or(path.len());
    while let Some(start) = path[pos..].find("{{").map(|i| i + pos) {
        ensure!(
            !path[pos..start].contains("}}"),
            "unmatched path binding delimiter"
        );
        let end = path[start + 2..]
            .find("}}")
            .context("unclosed path binding")?
            + start
            + 4;
        let name = &path[start + 2..end - 2];
        ensure!(identifier(name), "invalid path binding name");
        ensure!(
            start < query
                && path.as_bytes().get(start.wrapping_sub(1)) == Some(&b'/')
                && (end == path.len() || matches!(path.as_bytes()[end], b'/' | b'?')),
            "a path binding must occupy one complete path segment"
        );
        refs.push((start..end, name));
        pos = end;
    }
    ensure!(
        !path[pos..].contains("}}"),
        "unmatched path binding delimiter"
    );
    Ok(refs)
}

impl Flow {
    fn references(&self) -> Result<BTreeMap<&str, &str>> {
        let mut refs = BTreeMap::new();
        for (pointer, name) in self
            .capture
            .iter()
            .map(|(n, p)| (p, n))
            .chain(self.response_refs.iter())
        {
            if let Some(previous) = refs.insert(pointer.as_str(), name.as_str()) {
                ensure!(
                    previous == name,
                    "conflicting response bindings at {pointer}"
                );
            }
        }
        Ok(refs)
    }
    pub(super) fn validate(&self, req: &Req, names: &mut BTreeSet<String>) -> Result<()> {
        ensure!(
            (100..=599).contains(&self.expect_status),
            "invalid flow.expect_status"
        );
        for (_, name) in path_refs(&req.path)? {
            ensure!(
                names.contains(name),
                "path binding {name} has no earlier capture (cases run in name order)"
            );
        }
        for (name, pointer) in &self.capture {
            ensure!(identifier(name), "invalid capture name");
            check_pointer(pointer)?;
            ensure!(names.insert(name.clone()), "duplicate capture {name}");
        }
        for (pointer, name) in self.references()? {
            check_pointer(pointer)?;
            ensure!(
                names.contains(name),
                "response reference {name} has no capture"
            );
        }
        Ok(())
    }

    pub(super) fn read(doc: &DocumentMut) -> Result<Option<Self>> {
        let Some(item) = doc.get("flow") else {
            return Ok(None);
        };
        let fields = item.as_table_like().context("flow must be a table")?;
        let mut data = serde_json::Map::new();
        for (key, value) in fields.iter() {
            let value =
                match key {
                    "expect_status" => Value::from(
                        value
                            .as_integer()
                            .context("flow.expect_status must be an integer")?,
                    ),
                    "capture" | "response_refs" => {
                        let entries = value
                            .as_table_like()
                            .with_context(|| format!("flow.{key} must be a table"))?;
                        let mut map = serde_json::Map::new();
                        for (name, item) in entries.iter() {
                            map.insert(
                                name.to_string(),
                                Value::from(item.as_str().with_context(|| {
                                    format!("flow.{key} values must be strings")
                                })?),
                            );
                        }
                        Value::Object(map)
                    }
                    _ => anyhow::bail!("unknown flow field {key}"),
                };
            data.insert(key.to_string(), value);
        }
        Ok(Some(serde_json::from_value(Value::Object(data))?))
    }

    pub(super) fn write(&self, doc: &mut DocumentMut) {
        let mut flow = Table::new();
        flow["expect_status"] = value(i64::from(self.expect_status));
        if !self.capture.is_empty() {
            flow.insert("capture", Item::Table(table(&self.capture)));
        }
        if !self.response_refs.is_empty() {
            flow.insert("response_refs", Item::Table(table(&self.response_refs)));
        }
        doc.insert("flow", Item::Table(flow));
    }
}

#[derive(Default)]
pub(super) struct Bindings(BTreeMap<String, Value>);

fn scalar_kind(value: &Value) -> Result<&'static str> {
    match value {
        Value::String(s) if !s.is_empty() => Ok("string"),
        Value::Number(n) if n.is_i64() || n.is_u64() => Ok("integer"),
        _ => anyhow::bail!("a response binding must be a nonempty string or integer"),
    }
}

impl Bindings {
    pub(super) fn request(&self, req: &Req) -> Result<Req> {
        let mut path = String::new();
        let mut pos = 0;
        for (range, name) in path_refs(&req.path)? {
            let value = self
                .0
                .get(name)
                .with_context(|| format!("missing path binding {name}"))?;
            let text = value
                .as_str()
                .map(str::to_string)
                .unwrap_or_else(|| value.to_string());
            ensure!(
                text != "." && text != "..",
                "binding {name} cannot be a dot path segment"
            );
            path.push_str(&req.path[pos..range.start]);
            path.push_str(&percent_encode(&text));
            pos = range.end;
        }
        path.push_str(&req.path[pos..]);
        Ok(Req {
            path,
            ..req.clone()
        })
    }

    pub(super) fn response(&mut self, flow: &Flow, resp: &mut Resp) -> Result<()> {
        ensure!(
            resp.status == flow.expect_status,
            "expected flow status {}, got {}",
            flow.expect_status,
            resp.status
        );
        if flow.capture.is_empty() && flow.response_refs.is_empty() {
            return Ok(());
        }
        let mut body: Value =
            serde_json::from_slice(&resp.body).context("flow response is not valid JSON")?;
        for (name, pointer) in &flow.capture {
            let captured = body
                .pointer(pointer)
                .with_context(|| format!("capture {name}: missing response pointer {pointer}"))?;
            scalar_kind(captured).with_context(|| format!("capture {name}"))?;
            ensure!(!self.0.contains_key(name), "duplicate capture {name}");
            self.0.insert(name.clone(), captured.clone());
        }
        let references = flow.references()?;
        // Validate against the untouched response before replacing any fields.
        for (pointer, name) in &references {
            let actual = body
                .pointer(pointer)
                .with_context(|| format!("missing response reference {pointer}"))?;
            let expected = self
                .0
                .get(*name)
                .with_context(|| format!("missing response binding {name}"))?;
            ensure!(
                actual == expected,
                "response reference {pointer} does not match binding {name}"
            );
        }
        for (pointer, name) in &references {
            let target = body
                .pointer_mut(pointer)
                .context("response reference was replaced by an overlapping pointer")?;
            let kind = scalar_kind(target)?;
            *target = serde_json::json!({"$flow_binding": name, "type": kind});
        }
        resp.body = serde_json::to_vec(&body)?;
        Ok(())
    }
}
