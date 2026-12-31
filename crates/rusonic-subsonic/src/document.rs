//! Documento de una respuesta y cómo se escribe.
//!
//! Los handlers arman un árbol de [`Node`] sin saber el formato; el único que
//! lo convierte en texto es [`Format::write`], según el parámetro `f`. Los
//! nombres van en el padre: `one` para un hijo único y `list` para una lista,
//! que en JSON es un array aunque tenga cero o un elemento.

use std::sync::Arc;

use axum::body::Body;
use axum::http::header::{HeaderValue, CONTENT_LENGTH, CONTENT_TYPE, X_CONTENT_TYPE_OPTIONS};
use axum::response::Response;
use serde::ser::{Serialize, SerializeMap, Serializer};

use crate::auth::API_VERSION;

/// Largo máximo del nombre de la función de JSONP.
const MAX_CALLBACK: usize = 128;

/// Valor de un atributo. En XML es siempre texto; en JSON conserva su tipo.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Value {
    Text(String),
    Int(i64),
    Bool(bool),
}

impl From<&str> for Value {
    fn from(v: &str) -> Self {
        Value::Text(v.to_owned())
    }
}

impl From<&String> for Value {
    fn from(v: &String) -> Self {
        Value::Text(v.clone())
    }
}

impl From<String> for Value {
    fn from(v: String) -> Self {
        Value::Text(v)
    }
}

impl From<bool> for Value {
    fn from(v: bool) -> Self {
        Value::Bool(v)
    }
}

impl From<u32> for Value {
    fn from(v: u32) -> Self {
        Value::Int(v.into())
    }
}

impl From<i32> for Value {
    fn from(v: i32) -> Self {
        Value::Int(v.into())
    }
}

impl From<u64> for Value {
    fn from(v: u64) -> Self {
        Value::Int(i64::try_from(v).unwrap_or(i64::MAX))
    }
}

impl Serialize for Value {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Value::Text(v) => serializer.serialize_str(v),
            Value::Int(v) => serializer.serialize_i64(*v),
            Value::Bool(v) => serializer.serialize_bool(*v),
        }
    }
}

/// Hijos de un elemento, con el nombre que llevan.
#[derive(Debug, Clone)]
enum Child {
    One(&'static str, Node),
    List(&'static str, Vec<Node>),
}

/// Contenido de un elemento: atributos, texto e hijos.
#[derive(Debug, Clone, Default)]
pub(crate) struct Node {
    attrs: Vec<(&'static str, Value)>,
    text: Option<Value>,
    children: Vec<Child>,
}

impl Node {
    pub(crate) fn new() -> Node {
        Node::default()
    }

    pub(crate) fn attr(mut self, name: &'static str, value: impl Into<Value>) -> Node {
        self.attrs.push((name, value.into()));
        self
    }

    /// Atributo que no se escribe si no hay valor.
    pub(crate) fn attr_opt(self, name: &'static str, value: Option<impl Into<Value>>) -> Node {
        match value {
            Some(value) => self.attr(name, value),
            None => self,
        }
    }

    /// Texto del elemento; en JSON, la clave `value`.
    pub(crate) fn text(mut self, text: impl Into<Value>) -> Node {
        self.text = Some(text.into());
        self
    }

    /// Hijo que aparece una sola vez: en JSON, un objeto.
    pub(crate) fn one(mut self, name: &'static str, child: Node) -> Node {
        self.children.push(Child::One(name, child));
        self
    }

    /// Lista de hijos: en JSON, siempre un array.
    pub(crate) fn list(
        mut self,
        name: &'static str,
        children: impl IntoIterator<Item = Node>,
    ) -> Node {
        let children = children.into_iter().collect();
        self.children.push(Child::List(name, children));
        self
    }

    fn write_xml(&self, name: &str, out: &mut String) {
        out.push('<');
        out.push_str(name);
        self.write_xml_after_name(name, out);
    }

    fn write_xml_after_name(&self, name: &str, out: &mut String) {
        for (attr, value) in &self.attrs {
            out.push(' ');
            out.push_str(attr);
            out.push_str("=\"");
            write_xml_value(value, true, out);
            out.push('"');
        }
        if self.text.is_none() && self.children.is_empty() {
            out.push_str("/>");
            return;
        }
        out.push('>');
        if let Some(text) = &self.text {
            write_xml_value(text, false, out);
        }
        for child in &self.children {
            match child {
                Child::One(name, node) => node.write_xml(name, out),
                Child::List(name, nodes) => {
                    for node in nodes {
                        node.write_xml(name, out);
                    }
                }
            }
        }
        out.push_str("</");
        out.push_str(name);
        out.push('>');
    }
}

impl Serialize for Node {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        for (name, value) in &self.attrs {
            map.serialize_entry(name, value)?;
        }
        if let Some(text) = &self.text {
            map.serialize_entry("value", text)?;
        }
        for child in &self.children {
            match child {
                Child::One(name, node) => map.serialize_entry(name, node)?,
                Child::List(name, nodes) => map.serialize_entry(name, nodes)?,
            }
        }
        map.end()
    }
}

/// Escribe un valor escapado, en un atributo o como texto.
///
/// Un carácter que XML 1.0 no admite ni escapado (los de control) se cambia
/// por U+FFFD: si no, el cliente rechaza el documento entero. Un id que lo
/// tenga solo se puede seguir en JSON. Los saltos de línea y tabuladores de un
/// atributo van como referencia, porque el parser los convierte en espacios.
fn write_xml_value(value: &Value, in_attr: bool, out: &mut String) {
    let text = match value {
        Value::Text(text) => text,
        Value::Int(n) => return out.push_str(&n.to_string()),
        Value::Bool(b) => return out.push_str(if *b { "true" } else { "false" }),
    };
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\r' => out.push_str("&#13;"),
            '\n' if in_attr => out.push_str("&#10;"),
            '\t' if in_attr => out.push_str("&#9;"),
            '\n' | '\t' => out.push(c),
            '\0'..='\x1f' | '\u{fffe}' | '\u{ffff}' => out.push(char::REPLACEMENT_CHARACTER),
            _ => out.push(c),
        }
    }
}

/// Formato pedido con `f` (y `callback`, si es JSONP).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Format {
    Xml,
    Json,
    Jsonp(String),
}

impl Format {
    /// Uno desconocido o ausente es XML. None si es JSONP y falta la función
    /// o su nombre no es válido.
    pub(crate) fn new(f: Option<&str>, callback: Option<&str>) -> Option<Format> {
        match f {
            Some("json") => Some(Format::Json),
            Some("jsonp") => callback
                .filter(|name| is_function_name(name))
                .map(|name| Format::Jsonp(name.to_owned())),
            _ => Some(Format::Xml),
        }
    }

    /// Tipo MIME y cuerpo de un documento.
    fn write(&self, root: &Node) -> (&'static str, String) {
        match self {
            Format::Xml => {
                let mut out = String::from(
                    "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
                     <subsonic-response xmlns=\"http://subsonic.org/restapi\"",
                );
                root.write_xml_after_name("subsonic-response", &mut out);
                ("application/xml", out)
            }
            Format::Json => ("application/json", json(root)),
            Format::Jsonp(callback) => {
                // Dos caracteres que JSON admite y un script viejo no.
                let json = json(root)
                    .replace('\u{2028}', "\\u2028")
                    .replace('\u{2029}', "\\u2029");
                (
                    "text/javascript; charset=utf-8",
                    format!("{callback}({json});"),
                )
            }
        }
    }
}

fn json(root: &Node) -> String {
    let envelope = std::collections::BTreeMap::from([("subsonic-response", root)]);
    // Solo falla con claves que no son texto, y acá todas lo son.
    serde_json::to_string(&envelope).unwrap_or_default()
}

/// Nombre de función de JSONP: identificadores ASCII unidos por puntos. El
/// valor termina dentro de un script, así que cualquier otra cosa (paréntesis,
/// comillas, espacios, corchetes) permitiría ejecutar código ajeno.
fn is_function_name(name: &str) -> bool {
    name.len() <= MAX_CALLBACK
        && name.split('.').all(|part| {
            part.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_' || c == '$')
                && part
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '$')
        })
}

/// Documento adjunto a una respuesta, pendiente de escribir.
#[derive(Clone)]
struct Pending(Arc<Node>);

fn envelope(status: &'static str) -> Node {
    Node::new()
        .attr("status", status)
        .attr("version", API_VERSION)
}

/// Respuesta a la que [`finish`] le escribe el cuerpo.
fn pending(root: Node) -> Response {
    let mut response = Response::new(Body::empty());
    response.extensions_mut().insert(Pending(Arc::new(root)));
    response
}

/// Respuesta exitosa con un solo elemento.
pub(crate) fn ok(name: &'static str, content: Node) -> Response {
    pending(envelope("ok").one(name, content))
}

/// Respuesta exitosa sin contenido.
pub(crate) fn ok_empty() -> Response {
    pending(envelope("ok"))
}

/// Respuesta de error, ya escrita en `format`. Conserva el documento, así que
/// [`finish`] la corrige si quien la creó no sabía el formato pedido.
pub(crate) fn failed(code: u32, message: &str, format: &Format) -> Response {
    let error = Node::new().attr("code", code).attr("message", message);
    finish(pending(envelope("failed").one("error", error)), format)
}

/// Escribe en `format` el documento de una respuesta. Las que no tienen
/// (audio, imágenes) quedan como están.
pub(crate) fn finish(mut response: Response, format: &Format) -> Response {
    let Some(Pending(root)) = response.extensions().get::<Pending>().cloned() else {
        return response;
    };
    let (mime, body) = format.write(&root);
    *response.body_mut() = Body::from(body);
    let headers = response.headers_mut();
    // Era el del cuerpo anterior; axum pone el nuevo.
    headers.remove(CONTENT_LENGTH);
    headers.insert(CONTENT_TYPE, HeaderValue::from_static(mime));
    headers.insert(X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
    response
}

/// Un nodo suelto en XML, para los tests de quienes los arman.
#[cfg(test)]
pub(crate) fn xml_of(name: &str, node: &Node) -> String {
    let mut out = String::new();
    node.write_xml(name, &mut out);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> Node {
        let song = |id: &str| Node::new().attr("id", id).attr("track", 3u32);
        envelope("ok").one(
            "album",
            Node::new()
                .attr("id", "7")
                .attr("songCount", 2u64)
                .attr("year", 1975)
                .attr("public", true)
                .attr_opt("genre", None::<&str>)
                .list("song", [song("a"), song("b")])
                .list("disc", [])
                .one("note", Node::new().text("x < y")),
        )
    }

    #[test]
    fn xml_and_json_of_the_same_document() {
        let (mime, xml) = Format::Xml.write(&sample());
        assert_eq!(mime, "application/xml");
        assert_eq!(
            xml,
            r#"<?xml version="1.0" encoding="UTF-8"?>
<subsonic-response xmlns="http://subsonic.org/restapi" status="ok" version="1.16.1"><album id="7" songCount="2" year="1975" public="true"><song id="a" track="3"/><song id="b" track="3"/><note>x &lt; y</note></album></subsonic-response>"#
        );
        let (mime, json) = Format::Json.write(&sample());
        assert_eq!(mime, "application/json");
        assert_eq!(
            json,
            r#"{"subsonic-response":{"status":"ok","version":"1.16.1","album":{"id":"7","songCount":2,"year":1975,"public":true,"song":[{"id":"a","track":3},{"id":"b","track":3}],"disc":[],"note":{"value":"x < y"}}}}"#
        );
    }

    #[test]
    fn a_list_is_an_array_with_any_number_of_items() {
        for count in 0..3 {
            let root = Node::new().list("song", vec![Node::new(); count]);
            let json: serde_json::Value = serde_json::from_str(&json(&root)).unwrap();
            let songs = &json["subsonic-response"]["song"];
            assert_eq!(songs.as_array().unwrap().len(), count);
        }
    }

    #[test]
    fn xml_escapes_and_drops_what_xml_cannot_hold() {
        let text = "a&b<c>\"d\"\t\n\r\0\x01\x1b\u{fffe}\u{ffff}ñ🎵";
        let node = Node::new().attr("v", text).text(text);
        assert_eq!(
            xml_of("t", &node),
            "<t v=\"a&amp;b&lt;c&gt;&quot;d&quot;&#9;&#10;&#13;\u{fffd}\u{fffd}\u{fffd}\u{fffd}\u{fffd}ñ🎵\">\
             a&amp;b&lt;c&gt;&quot;d&quot;\t\n&#13;\u{fffd}\u{fffd}\u{fffd}\u{fffd}\u{fffd}ñ🎵</t>"
        );
        // En JSON el valor llega intacto.
        let back: serde_json::Value = serde_json::from_str(&json(&node)).unwrap();
        assert_eq!(back["subsonic-response"]["v"], text);
    }

    #[test]
    fn huge_numbers_are_clamped() {
        assert_eq!(Value::from(u64::MAX), Value::Int(i64::MAX));
    }

    #[test]
    fn jsonp_wraps_and_escapes_line_separators() {
        let format = Format::new(Some("jsonp"), Some("jQuery.cb_1")).unwrap();
        let (mime, body) = format.write(&Node::new().attr("v", "a\u{2028}b\u{2029}"));
        assert_eq!(mime, "text/javascript; charset=utf-8");
        assert_eq!(
            body,
            r#"jQuery.cb_1({"subsonic-response":{"v":"a\u2028b\u2029"}});"#
        );
    }

    #[test]
    fn unknown_format_is_xml() {
        for f in [None, Some(""), Some("xml"), Some("JSON"), Some("yaml")] {
            assert_eq!(Format::new(f, Some("cb")), Some(Format::Xml), "{f:?}");
        }
        assert_eq!(Format::new(Some("json"), Some("1(")), Some(Format::Json));
    }

    #[test]
    fn callback_must_be_a_function_name() {
        for good in ["cb", "_cb", "$", "$.cb", "jQuery123_456", "a.b.c"] {
            let format = Format::new(Some("jsonp"), Some(good));
            assert_eq!(format, Some(Format::Jsonp(good.into())));
        }
        let long = "a".repeat(MAX_CALLBACK + 1);
        for bad in [
            "",
            ".",
            "a.",
            ".a",
            "a..b",
            "1a",
            "a.1",
            "alert(1)//",
            "a;b",
            "a b",
            "a\nb",
            "a[0]",
            "a-b",
            "<script>",
            "a'",
            "a\"",
            "a/*",
            "ñandu",
            "a\u{2028}b",
            &long,
        ] {
            assert_eq!(Format::new(Some("jsonp"), Some(bad)), None, "{bad:?}");
        }
        assert_eq!(Format::new(Some("jsonp"), None), None);
    }

    #[test]
    fn responses_without_a_document_are_left_alone() {
        let audio = Response::builder()
            .header(CONTENT_TYPE, "audio/mpeg")
            .body(Body::empty())
            .unwrap();
        let same = finish(audio, &Format::Json);
        assert_eq!(same.headers()[CONTENT_TYPE], "audio/mpeg");
    }
}
