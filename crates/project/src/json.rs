//! JSON read with the line of every value, so a problem in a catalog names its line.
use serde_json::{Map, Number, Value};

/// One JSON value and the line it starts on, counted from 1.
#[derive(Clone, Debug, PartialEq)]
pub struct Node {
    pub line: u32,
    pub json: Json,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Json {
    Null,
    Bool(bool),
    Number(Number),
    String(String),
    Array(Vec<Node>),
    /// Keys in the order written.
    Object(Vec<(String, Node)>),
}

impl Node {
    pub fn get(&self, key: &str) -> Option<&Node> {
        match &self.json {
            Json::Object(entries) => entries.iter().find(|(k, _)| k == key).map(|(_, v)| v),
            _ => None,
        }
    }

    pub fn as_str(&self) -> Option<&str> {
        match &self.json {
            Json::String(s) => Some(s),
            _ => None,
        }
    }

    pub fn as_f64(&self) -> Option<f64> {
        match &self.json {
            Json::Number(n) => n.as_f64(),
            _ => None,
        }
    }

    pub fn as_array(&self) -> Option<&[Node]> {
        match &self.json {
            Json::Array(items) => Some(items),
            _ => None,
        }
    }

    pub fn as_object(&self) -> Option<&[(String, Node)]> {
        match &self.json {
            Json::Object(entries) => Some(entries),
            _ => None,
        }
    }

    /// What a message calls this kind of value.
    pub fn kind(&self) -> &'static str {
        match self.json {
            Json::Null => "null",
            Json::Bool(_) => "true or false",
            Json::Number(_) => "a number",
            Json::String(_) => "text",
            Json::Array(_) => "a list",
            Json::Object(_) => "an object",
        }
    }

    pub fn to_value(&self) -> Value {
        match &self.json {
            Json::Null => Value::Null,
            Json::Bool(b) => Value::Bool(*b),
            Json::Number(n) => Value::Number(n.clone()),
            Json::String(s) => Value::String(s.clone()),
            Json::Array(items) => Value::Array(items.iter().map(Node::to_value).collect()),
            Json::Object(entries) => {
                Value::Object(entries.iter().map(|(k, v)| (k.clone(), v.to_value())).collect::<Map<_, _>>())
            }
        }
    }
}

/// Why a text is not JSON, and the line where reading stopped.
#[derive(Clone, Debug, PartialEq)]
pub struct Error {
    pub line: u32,
    pub message: String,
}

struct Reader<'a> {
    text: &'a str,
    bytes: &'a [u8],
    at: usize,
    line: u32,
}

/// Reads one JSON document.
pub fn parse(text: &str) -> Result<Node, Error> {
    let mut reader = Reader { text, bytes: text.as_bytes(), at: 0, line: 1 };
    let node = reader.value(0)?;
    reader.space();
    if reader.at < reader.bytes.len() {
        return Err(reader.fail("more text after the JSON value"));
    }
    Ok(node)
}

impl Reader<'_> {
    fn fail(&self, message: &str) -> Error {
        Error { line: self.line, message: message.to_owned() }
    }

    fn space(&mut self) {
        while let Some(&b) = self.bytes.get(self.at) {
            match b {
                b'\n' => self.line += 1,
                b' ' | b'\t' | b'\r' => (),
                _ => break,
            }
            self.at += 1;
        }
    }

    fn value(&mut self, depth: usize) -> Result<Node, Error> {
        if depth > 256 {
            return Err(self.fail("nested more than 256 deep"));
        }
        self.space();
        let line = self.line;
        let json = match self.bytes.get(self.at) {
            None => return Err(self.fail("the text ends where a value should be")),
            Some(b'{') => {
                self.at += 1;
                let mut entries: Vec<(String, Node)> = Vec::new();
                self.space();
                if self.bytes.get(self.at) == Some(&b'}') {
                    self.at += 1;
                } else {
                    loop {
                        self.space();
                        if self.bytes.get(self.at) != Some(&b'"') {
                            return Err(self.fail("expected a key in quotes"));
                        }
                        let key = self.string()?;
                        if entries.iter().any(|(k, _)| *k == key) {
                            return Err(self.fail(&format!("key {key:?} appears twice in one object")));
                        }
                        self.space();
                        if self.bytes.get(self.at) != Some(&b':') {
                            return Err(self.fail("expected : after a key"));
                        }
                        self.at += 1;
                        let value = self.value(depth + 1)?;
                        entries.push((key, value));
                        self.space();
                        match self.bytes.get(self.at) {
                            Some(b',') => self.at += 1,
                            Some(b'}') => {
                                self.at += 1;
                                break;
                            }
                            _ => return Err(self.fail("expected , or } after a value")),
                        }
                    }
                }
                Json::Object(entries)
            }
            Some(b'[') => {
                self.at += 1;
                let mut items = Vec::new();
                self.space();
                if self.bytes.get(self.at) == Some(&b']') {
                    self.at += 1;
                } else {
                    loop {
                        items.push(self.value(depth + 1)?);
                        self.space();
                        match self.bytes.get(self.at) {
                            Some(b',') => self.at += 1,
                            Some(b']') => {
                                self.at += 1;
                                break;
                            }
                            _ => return Err(self.fail("expected , or ] after a value")),
                        }
                    }
                }
                Json::Array(items)
            }
            Some(b'"') => Json::String(self.string()?),
            Some(b't') => self.word("true", Json::Bool(true))?,
            Some(b'f') => self.word("false", Json::Bool(false))?,
            Some(b'n') => self.word("null", Json::Null)?,
            Some(b'-' | b'0'..=b'9') => {
                let start = self.at;
                while self.bytes.get(self.at).is_some_and(|b| b"+-.eE0123456789".contains(b)) {
                    self.at += 1;
                }
                let token = &self.text[start..self.at];
                Json::Number(serde_json::from_str(token).map_err(|_| self.fail(&format!("{token:?} is not a number")))?)
            }
            Some(_) => return Err(self.fail("expected a value")),
        };
        Ok(Node { line, json })
    }

    fn word(&mut self, word: &str, json: Json) -> Result<Json, Error> {
        if self.text[self.at..].starts_with(word) {
            self.at += word.len();
            Ok(json)
        } else {
            Err(self.fail("expected a value"))
        }
    }

    fn string(&mut self) -> Result<String, Error> {
        let start = self.at;
        self.at += 1;
        loop {
            match self.bytes.get(self.at) {
                None | Some(b'\n') => return Err(self.fail("a string is not closed on its line")),
                Some(b'\\') => self.at += 2,
                Some(b'"') => {
                    self.at += 1;
                    break;
                }
                Some(_) => self.at += 1,
            }
        }
        let token = self.text.get(start..self.at).ok_or_else(|| self.fail("a string is not closed"))?;
        serde_json::from_str(token).map_err(|e| self.fail(&format!("bad string: {e}")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_value_knows_its_line() {
        let node = parse("{\n  \"a\": 1,\n  \"b\": [\n    \"x\",\n    {\"c\": null}\n  ]\n}").unwrap();
        assert_eq!(node.line, 1);
        assert_eq!(node.get("a").unwrap().line, 2);
        let b = node.get("b").unwrap();
        assert_eq!(b.line, 3);
        assert_eq!(b.as_array().unwrap()[0].line, 4);
        assert_eq!(b.as_array().unwrap()[1].get("c").unwrap().line, 5);
        assert_eq!(node.to_value(), serde_json::json!({"a": 1, "b": ["x", {"c": null}]}));
    }

    #[test]
    fn bad_json_says_where() {
        assert_eq!(parse("{\n\"a\": 1,\n}").unwrap_err(), Error { line: 3, message: "expected a key in quotes".into() });
        assert_eq!(parse("{\"a\": 1, \"a\": 2}").unwrap_err().message, "key \"a\" appears twice in one object");
        assert_eq!(parse("[1,\n\n 2 3]").unwrap_err().line, 3);
        assert_eq!(parse("\"\\u00e9\\n\"").unwrap().as_str(), Some("é\n"));
        assert!(parse("[01]").is_err());
        assert!(parse("[1] x").is_err());
    }
}
