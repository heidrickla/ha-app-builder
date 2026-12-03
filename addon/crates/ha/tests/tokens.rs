//! What reaches the builder of a state's attributes: all of them, the access token taken off.
#![allow(clippy::disallowed_methods)]

use ha::strip_tokens;
use serde_json::{Map, Value, json};

fn stripped(attributes: &Value) -> Value {
    let mut map: Map<String, Value> = attributes.as_object().unwrap().clone();
    strip_tokens(&mut map);
    Value::Object(map)
}

#[test]
fn a_cameras_token_is_cut_from_its_state_and_its_picture() {
    let got = stripped(&json!({
        "access_token": "abc",
        "entity_picture": "/api/camera_proxy/camera.x?token=abc",
        "friendly_name": "Porch",
    }));
    assert_eq!(
        got,
        json!({"entity_picture": "/api/camera_proxy/camera.x", "friendly_name": "Porch"})
    );
}

#[test]
fn a_pictures_other_query_parameters_are_kept() {
    let got = stripped(&json!({
        "entity_picture": "/api/media_player_proxy/media_player.x?token=abc&cache=1",
        "entity_picture_local": "/api/media_player_proxy/media_player.x?cache=1&token=abc#top",
    }));
    assert_eq!(
        got,
        json!({
            "entity_picture": "/api/media_player_proxy/media_player.x?cache=1",
            "entity_picture_local": "/api/media_player_proxy/media_player.x?cache=1#top",
        })
    );
}

#[test]
fn a_token_named_in_any_encoding_or_more_than_once_is_cut() {
    let got = stripped(&json!({
        "entity_picture": "/api/image_proxy/image.x?%74oken=a&token=b&token&tokens=keep",
    }));
    assert_eq!(
        got,
        json!({"entity_picture": "/api/image_proxy/image.x?tokens=keep"})
    );
}

#[test]
fn an_external_picture_and_every_other_attribute_pass_unchanged() {
    let attributes = json!({
        "entity_picture": "https://images.example.com/cover.jpg?size=large",
        "friendly_name": "Den speaker",
        "wash_program": {"name": "cotton", "steps": [1, 2, 3]},
        "media_title": "/api/hls/x?authSig=whatever",
        "token": "a plain attribute named token",
    });
    assert_eq!(stripped(&attributes), attributes);
}

#[test]
fn a_picture_that_is_not_text_is_left_as_it_is() {
    let attributes = json!({"entity_picture": null, "entity_picture_local": 7});
    assert_eq!(stripped(&attributes), attributes);
}
