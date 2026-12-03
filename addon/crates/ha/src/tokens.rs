//! The one cut made to a state before it reaches the builder: the access token. Home Assistant
//! puts it in the `token` query parameter of an image's address and, on a camera or an image,
//! in the `access_token` attribute (`components/camera/__init__.py`, `image/__init__.py`).
//! Every other attribute passes as Home Assistant reports it.

use serde_json::{Map, Value};

/// The attributes that hold an address Home Assistant signs with the access token.
const PICTURES: &[&str] = &["entity_picture", "entity_picture_local"];

/// Takes the access token off a state's attributes: the `access_token` attribute, and the
/// `token` query parameter of a text `entity_picture` and `entity_picture_local`, keeping the
/// other parameters in their order and dropping a `?` left with none.
pub fn strip_tokens(attributes: &mut Map<String, Value>) {
    attributes.remove("access_token");
    for key in PICTURES {
        if let Some(Value::String(address)) = attributes.get_mut(*key) {
            *address = without_token(address);
        }
    }
}

fn without_token(address: &str) -> String {
    let (head, fragment) = match address.split_once('#') {
        Some((head, fragment)) => (head, Some(fragment)),
        None => (address, None),
    };
    let Some((path, query)) = head.split_once('?') else {
        return address.to_owned();
    };
    let kept: Vec<&str> = query
        .split('&')
        .filter(|part| {
            let name = part.split_once('=').map_or(*part, |(name, _)| name);
            !part.is_empty() && decoded(name) != "token"
        })
        .collect();
    let mut out = path.to_owned();
    if !kept.is_empty() {
        out.push('?');
        out.push_str(&kept.join("&"));
    }
    if let Some(fragment) = fragment {
        out.push('#');
        out.push_str(fragment);
    }
    out
}

/// A query name as the server reads it, each `%XX` a byte, so `%74oken` is `token` too.
fn decoded(name: &str) -> String {
    let bytes = name.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let byte = bytes
            .get(i + 1..i + 3)
            .filter(|pair| bytes[i] == b'%' && pair.iter().all(u8::is_ascii_hexdigit))
            .and_then(|pair| std::str::from_utf8(pair).ok())
            .and_then(|pair| u8::from_str_radix(pair, 16).ok());
        if let Some(b) = byte {
            out.push(b);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}
