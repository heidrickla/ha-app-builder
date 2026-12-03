await ha.ready;
await ha.call("lock", "lock", {}, ["lock.front_door"]);
await ha.call("homeassistant", "restart");
await ha.call("camera", "turn_on", {}, { entity_id: "camera.porch" });
await ha.call("cover", "open_cover", {}, "cover.garage_door");
