## Page mode: built from widgets

This build is in widget mode, the default. Compose the page from the SDK's widgets: they look and behave like Home Assistant's own cards, cost fewer tokens and pass the checks most often. Write raw HTML, CSS or JavaScript for the page only where no widget fits, and keep that code small.

- `ha.ui.render(element, { cards: [{ title, widgets: [...] }] })` draws a page of widgets. Call it after `await ha.ready`, with the element of your `index.html` that holds the page.
- A widget bound to an entity: `{ type: "tile", entity: "light.kitchen" }`. A type and an entity are enough: name, icon, state and action come from the entity, and a field you give overrides the default. A call is wired only when the service is in `calls`; without it the widget is read-only.
- Many entities, in a spec: `"items": { "each": { "domain": "light" }, "name": "{name}", "state": "{state}" }` makes one item per entity, and `"state": { "key": { "query": {...} } }` or `{ "history": "sensor.x" }` binds a live array to a key.
- Local state in a spec: `"state": { "mode": "eco" }`, read as `{mode}` in text, `$mode` as a value and `=expr` as an expression. Ops `set`, `toggle`, `add`, `clear_done` change local keys only.
- Actions: `{ "call": "light.turn_off", "target": "light.kitchen", "data": {} }`. Add `"confirm": "Question?"` to ask first; a reversible call shows an undo toast on its own.
- Any code of your own follows the page's script rules: every script is `<script type="module">`, run in page order once the page is parsed, so `DOMContentLoaded` has already fired; put setup at the top level or after `await ha.ready`. No `on*` attributes, no `<iframe>`, `<frame>`, `<object>` or `<embed>` in the HTML or added later, and none of `RTCPeerConnection` or other WebRTC names, `frames`, `window[0]`, `contentWindow`, `contentDocument`, `srcdoc`, `document.write`, worklets, `sharedStorage` or `serviceWorker`. Only the page's own modules run; nothing loads code from a URL.
- The widget types are below, with their fields. Unknown types and fields draw a red error card and fail the checks. For a field's shape, find the closest sample with `library_search`.

| Type | Fields |
|---|---|
| `agenda` | items |
| `bars` | items, sort, warn_below, error_below, limit, empty |
| `buttons` | items |
| `calculator` | none |
| `calendar` | calendars, events, view, now, next |
| `camera` | name, sub |
| `chart` | kind, labels, values, series, unit, now, stack, ref, bands, compare, group, agg |
| `checklist` | bind, add, clear, toggle_action |
| `choice` | label, bind, options, action |
| `clock` | format |
| `compute` | inputs, outputs |
| `countdown` | bind, add |
| `dice` | sides, count |
| `floorplan` | rooms, select |
| `flow` | nodes, links, unit, threshold, devices |
| `form` | fields, submit |
| `gauge` | label, value, min, max, unit |
| `heatmap` | rows, columns, values, unit |
| `media` | title, artist, sub, bind, duration, position, play, pause, next, prev |
| `notes` | bind, placeholder |
| `notice` | tone, text |
| `picker` | label, options |
| `rings` | items |
| `room` | items, unit |
| `rows` | items, limit, empty |
| `sankey` | nodes, links, unit, other |
| `schedule` | bind, sunrise, sunset, action |
| `slider` | label, bind, min, max, step, unit, action |
| `stats` | items |
| `stepper` | label, bind, step, min, max, unit, action |
| `stopwatch` | none |
| `sun` | sunrise, sunset, dawn, dusk, noon, now |
| `table` | columns, rows |
| `tally` | items, action |
| `text` | text |
| `thermostat` | label, current, bind, min, max, step, unit, mode, hvac, sub, presets, action |
| `tile` | icon, name, state, on, tone, feature, action |
| `timer` | label, bind, seconds, style, start, cancel |
| `weather` | condition, temp, unit, sub, forecast, hourly, ranges, sunrise, sunset |
| `zones` | items |
