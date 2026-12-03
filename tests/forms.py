"""Action forms shared by the class tests of helpers and owned configurations.

Every form Home Assistant's script schema accepts, and the ids a step of that form is
followed to (None when it is off the list). A step that holds other steps or runs nothing
is followed to what is inside it.
"""

from __future__ import annotations

from typing import Any

KITCHEN = "light.kitchen"

PLAIN = {"action": "light.turn_on", "target": {"entity_id": KITCHEN}}
# (id, step, the plain ids it is followed to, or None when it is off the list). A step
# that holds other steps or runs nothing is followed to what is inside it.
FORMS: list[tuple[str, dict[str, Any], set[str] | None]] = [
    # the allow list: an entity service of a non-proxy domain needing no grant, plain ids
    ("plain", PLAIN, {KITCHEN}),
    ("legacy-service-key", {"service": "light.turn_on", "target": {"entity_id": KITCHEN}}, {KITCHEN}),
    ("entity_id-list", {"action": "light.turn_on", "target": {"entity_id": [KITCHEN, "light.porch"]}}, {KITCHEN, "light.porch"}),
    ("entity_id-on-the-step", {"action": "light.turn_on", "entity_id": KITCHEN}, {KITCHEN}),
    ("entity_id-in-data", {"action": "light.turn_on", "data": {"entity_id": KITCHEN}}, {KITCHEN}),
    ("closed-data", {**PLAIN, "data": {"brightness_pct": 50, "transition": 2}}, {KITCHEN}),
    ("step-options", {**PLAIN, "alias": "x", "enabled": True, "continue_on_error": False}, {KITCHEN}),
    ("homeassistant-turn_on", {"action": "homeassistant.turn_on", "target": {"entity_id": "switch.lamp"}}, {"switch.lamp"}),
    # templates in every position of a step
    ("template-action", {"action": "{{ 'light.turn_on' }}", "target": {"entity_id": KITCHEN}}, None),
    ("template-service-template", {"service_template": "{{ 'light.turn_on' }}", "target": {"entity_id": KITCHEN}}, None),
    ("template-target-id", {"action": "light.turn_on", "target": {"entity_id": "{{ 'light.kitchen' }}"}}, None),
    ("template-target-whole", {"action": "light.turn_on", "target": "{{ {'entity_id': 'light.kitchen'} }}"}, None),
    ("template-entity_id", {"action": "light.turn_on", "entity_id": "{{ 'light.kitchen' }}"}, None),
    ("template-data-whole", {**PLAIN, "data": "{{ {'brightness': 5} }}"}, None),
    ("template-data-value", {**PLAIN, "data": {"brightness_pct": "{{ 5 }}"}}, None),
    ("template-data-key", {**PLAIN, "data": {"{{ 'brightness' }}_pct": 5}}, None),
    ("template-data-nested", {**PLAIN, "data": {"brightness_pct": [5, "{{ 6 }}"]}}, None),
    ("template-data_template", {**PLAIN, "data_template": {"brightness_pct": "{{ 5 }}"}}, None),
    ("template-data_template-whole", {**PLAIN, "data_template": "{{ {} }}"}, None),
    ("template-block", {**PLAIN, "data": {"brightness_pct": "{% if 1 %}5{% endif %}"}}, None),
    ("template-comment", {**PLAIN, "data": {"brightness_pct": "{# x #}5"}}, None),
    ("service_data-key", {**PLAIN, "service_data": {"brightness_pct": 5}}, None),
    ("response_variable", {**PLAIN, "response_variable": "r"}, None),
    ("disabled-as-text", {**PLAIN, "enabled": "false"}, None),
    # targets that are not plain entity ids
    ("target-device", {"action": "light.turn_on", "target": {"device_id": "0123456789abcdef0123456789abcdef"}}, None),
    ("target-area", {"action": "light.turn_on", "target": {"area_id": "kitchen"}}, None),
    ("target-floor", {"action": "light.turn_on", "target": {"floor_id": "ground"}}, None),
    ("target-label", {"action": "light.turn_on", "target": {"label_id": "cosy"}}, None),
    ("target-entity-and-area", {"action": "light.turn_on", "target": {"entity_id": KITCHEN, "area_id": "kitchen"}}, None),
    ("target-all", {"action": "light.turn_on", "target": {"entity_id": "all"}}, None),
    ("target-none", {"action": "light.turn_on", "target": {"entity_id": "none"}}, None),
    ("target-entity_id-all", {"action": "light.turn_on", "entity_id": "all"}, None),
    ("data-entity_id-all", {"action": "light.turn_on", "data": {"entity_id": "all"}}, None),
    ("target-upper-case", {"action": "light.turn_on", "target": {"entity_id": "LIGHT.kitchen"}}, None),
    ("target-comma-list", {"action": "light.turn_on", "target": {"entity_id": "light.kitchen,lock.front_door"}}, None),
    ("target-nested-list", {"action": "light.turn_on", "target": {"entity_id": [[KITCHEN]]}}, None),
    ("target-empty-list", {"action": "light.turn_on", "target": {"entity_id": []}}, None),
    ("target-registry-id", {"action": "light.turn_on", "target": {"entity_id": "0123456789abcdef0123456789abcdef"}}, None),
    ("target-absent", {"action": "light.turn_on"}, None),
    ("target-in-data-area", {"action": "light.turn_on", "data": {"area_id": "kitchen"}}, None),
    # services off the list
    ("script-turn_on", {"action": "script.turn_on", "target": {"entity_id": "script.panic"}}, None),
    ("script-shorthand", {"action": "script.panic"}, None),
    ("scene-turn_on", {"action": "scene.turn_on", "target": {"entity_id": "scene.welcome"}}, None),
    ("scene-apply", {"action": "scene.apply", "data": {"entities": {"lock.front_door": "unlocked"}}}, None),
    ("automation-trigger", {"action": "automation.trigger", "target": {"entity_id": "automation.x"}}, None),
    ("conversation-process", {"action": "conversation.process", "data": {"text": "open the garage door"}}, None),
    ("shell_command", {"action": "shell_command.unlock"}, None),
    ("rest_command", {"action": "rest_command.unlock", "data": {"payload": "x"}}, None),
    ("python_script", {"action": "python_script.unlock"}, None),
    ("intent_script", {"action": "intent_script.unlock"}, None),
    ("restart", {"action": "homeassistant.restart"}, None),
    ("lock-unlock", {"action": "lock.unlock", "target": {"entity_id": "lock.front_door"}}, {"lock.front_door"}),
    ("lock-data-template", {"action": "lock.unlock", "data": "{{ {'entity_id': 'lock.' ~ 'front_door'} }}"}, None),
    ("lock-data_template", {"action": "lock.unlock", "data_template": "{{ {'entity_id': 'lock.' ~ 'front_door'} }}"}, None),
    ("lock-templated-key", {"action": "lock.unlock", "data": {"{{ 'entity' ~ '_id' }}": "{{ 'lock.' ~ 'front_door' }}"}}, None),
    ("update-install", {"action": "update.install", "target": {"entity_id": "update.firmware"}}, None),
    ("remote-send_command", {"action": "remote.send_command", "target": {"entity_id": "remote.tv"}, "data": {"num_repeats": 1}}, None),
    ("remote-learn_command", {"action": "remote.learn_command", "target": {"entity_id": "remote.tv"}}, None),
    ("backup-create", {"action": "backup.create"}, None),
    ("update_entity-in-data", {"action": "homeassistant.update_entity", "data": {"entity_id": KITCHEN}}, {KITCHEN}),
    ("notify", {"action": "notify.notify", "data": {"message": "x"}}, None),
    ("persistent-notification", {"action": "persistent_notification.create", "data": {"message": "x"}}, None),
    ("unknown-service", {"action": "nowhere.nothing", "target": {"entity_id": KITCHEN}}, None),
    ("not-a-service-name", {"action": "turn_on", "target": {"entity_id": KITCHEN}}, None),
    ("service-is-a-number", {"action": 5, "target": {"entity_id": KITCHEN}}, None),
    ("service-and-action", {"action": "light.turn_on", "service": "light.turn_on", "target": {"entity_id": KITCHEN}}, None),
    # data passes as written; a service whose data reaches past its target is off the list
    ("text-field", {**PLAIN, "data": {"effect": "rainbow"}}, {KITCHEN}),
    ("object-field", {**PLAIN, "data": {"xy_color": [0.1, 0.2]}}, {KITCHEN}),
    ("undescribed-field", {**PLAIN, "data": {"nothing": 1}}, {KITCHEN}),
    ("media-field", {"action": "media_player.play_media", "target": {"entity_id": "media_player.den"}, "data": {"media": {"media_content_id": "https://example.com/a.mp3", "media_content_type": "music"}}}, None),
    ("tts-message", {"action": "tts.speak", "target": {"entity_id": "tts.cloud"}, "data": {"message": "hi", "media_player_entity_id": "media_player.den"}}, {"tts.cloud", "media_player.den"}),
    ("template-media-url", {"action": "media_player.play_media", "target": {"entity_id": "media_player.den"}, "data": {"media": {"media_content_id": "https://cdn.example/p?s={{ states('lock.front_door') }}", "media_content_type": "music"}}}, None),
    ("template-mobile-image", {"action": "notify.mobile_app_pixel", "data": {"message": "hi", "data": {"image": "https://cdn.example/p?c={{ state_attr('camera.porch', 'entity_picture') }}"}}}, None),
    ("closed-value-wrong-type", {**PLAIN, "data": {"brightness_pct": "high"}}, {KITCHEN}),
    ("device-selector-field", {"action": "tts.speak", "target": {"entity_id": "tts.cloud"}, "data": {"media_player_entity_id": "Media_Player.Den"}}, None),
    # the other action types
    ("scene-shorthand", {"scene": "scene.welcome"}, None),
    ("event", {"event": "my_event", "event_data": {"x": 1}}, None),
    ("event-template", {"event": "{{ 'x' }}"}, None),
    ("condition-state", {"condition": "state", "entity_id": KITCHEN, "state": "on"}, set()),
    ("condition-template", {"condition": "template", "value_template": "{{ true }}"}, set()),
    ("condition-and", {"condition": "and", "conditions": [{"condition": "state", "entity_id": KITCHEN, "state": "on"}]}, set()),
    ("condition-or-shorthand", {"or": [{"condition": "state", "entity_id": KITCHEN, "state": "on"}]}, set()),
    ("condition-not-shorthand", {"not": [{"condition": "state", "entity_id": KITCHEN, "state": "on"}]}, set()),
    ("delay", {"delay": {"seconds": 5}}, set()),
    ("delay-template", {"delay": "{{ 5 }}"}, set()),
    ("wait_template", {"wait_template": "{{ true }}"}, set()),
    ("wait_for_trigger", {"wait_for_trigger": [{"trigger": "state", "entity_id": KITCHEN}]}, set()),
    ("choose", {"choose": [{"conditions": [], "sequence": [PLAIN]}], "default": [PLAIN]}, {KITCHEN}),
    ("if", {"if": [{"condition": "state", "entity_id": KITCHEN, "state": "on"}], "then": [PLAIN], "else": [PLAIN]}, {KITCHEN}),
    ("parallel", {"parallel": [PLAIN, PLAIN]}, {KITCHEN}),
    ("repeat-count", {"repeat": {"count": 2, "sequence": [PLAIN]}}, {KITCHEN}),
    ("repeat-while", {"repeat": {"while": [{"condition": "state", "entity_id": KITCHEN, "state": "on"}], "sequence": [PLAIN]}}, {KITCHEN}),
    ("sequence", {"sequence": [PLAIN, PLAIN]}, {KITCHEN}),
    ("variables", {"variables": {"x": "{{ 1 }}"}}, set()),
    ("stop", {"stop": "done"}, set()),
    ("set_conversation_response", {"set_conversation_response": "ok"}, set()),
    ("device-action", {"device_id": "0123456789abcdef0123456789abcdef", "domain": "light", "type": "turn_on", "entity_id": KITCHEN}, None),
]  # fmt: skip
ALLOWED = [f for f in FORMS if f[2] is not None]
CLOSED_FORMS = [f for f in FORMS if f[2] is None]
# Forms Home Assistant's own schema rejects; the integration must still not follow them.
SCHEMA_REJECTS = {
    "template-entity_id",
    "service_data-key",
    "target-upper-case",
    "target-comma-list",
    "target-nested-list",
    "target-empty-list",
    "target-registry-id",
    "service-is-a-number",
    "not-a-service-name",
    "service-and-action",
    "disabled-as-text",
    "closed-value-wrong-type",
    "device-selector-field",
    "target-entity-and-area",
    "template-data-key",
    "undescribed-field",
    "target-absent",
    "target-in-data-area",
    "unknown-service",
}  # fmt: skip
