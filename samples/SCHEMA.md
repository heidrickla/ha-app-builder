# Sample format

Each category is one file, `samples/<category>.json`. A sample is what a person would ask the builder for, what the builder should produce, and how to tell that it did. The same files are the demo's library and the builder's regression suite: `samples check` validates them against the services in `catalogue.json`, and `samples bundle` writes `demo/samples.js`.

```json
{
  "category": { "id": "lighting", "name": "Lighting", "icon": "bulb" },
  "samples": [ { "id": "lights-left-on", "...": "..." } ]
}
```

## Sample

| Field | Type | Rule |
|---|---|---|
| `id` | string | kebab-case, unique across all files |
| `name` | string | at most 32 characters, sentence case |
| `icon` | string | a name from the icon list below |
| `blurb` | string | one sentence, at most 100 characters, says what it does |
| `chip` | string, optional | the suggestion text in the builder; defaults to `name` |
| `outcome` | `build` or `refuse` | `refuse` is for requests the builder must decline |
| `prompt` | string | what a person types, in everyday words |
| `reply` | string | the builder's answer: what it found, built and why; `<code>` is the only markup |
| `access` | object | the manifest the built app must have (below); `build` only |
| `requires` | array, optional | integrations beyond core whose services it calls, such as `zwave_js` |
| `grant` | object | `{ "text", "err" }`; required exactly when `access.sensitive` or `access.internet` is not empty |
| `checks` | array | acceptance checks (below); at least 3 for `build`, at least 2 for `refuse` |
| `preview` | object | the working preview (below); `build` only |
| `followups` | array, optional | later versions, each `{ chip, prompt, reply, access, grant?, checks?, preview? }`; `access` is the whole manifest after the change, `preview` replaces the earlier one when given |

## Access

Every list may be empty. Example entity ids are generic (`light.kitchen`, `person.alex`), never someone's real home.

| Field | Holds | Example |
|---|---|---|
| `reads` | entity ids, a whole domain, a domain narrowed by device class, or `*` for every entity (health views only) | `light.kitchen`, `light.*`, `sensor.*[battery]` |
| `calls` | `domain.service` from the catalogue, or `notify.mobile_app_<device>` | `light.turn_off` |
| `owns` | helpers and automations the app creates and removes with itself | `timer.kitchen_1`, `automation.laundry_done` |
| `stores` | the app's own storage | `{ "what": "results", "scope": "user" }` (`user` or `shared`) |
| `internet` | host names reached through Home Assistant | `api.open-meteo.com` |
| `sensitive` | the sensitive entities or selectors the app touches | `lock.front_door` |

The checker enforces:

| Rule | Why |
|---|---|
| Every call is a real service in the catalogue's Home Assistant version | the guest sample once called `lock.set_usercode`, which core does not have |
| A call whose service targets entities has at least one read or owned entity in a target domain | an app cannot call `light.turn_off` with no light |
| Owned entities are in `automation`, `script`, `timer`, `counter`, `schedule` or an `input_*` domain | those are what an app can create and delete safely |
| Calls in `lock`, `alarm_control_panel`, `hassio`, `backup`, `update.install`, `homeassistant.restart`, `homeassistant.stop`, any `cover` call where a garage, gate or door cover is read, any `camera` read, and every service whose reach its target does not bound are sensitive: each is listed in `sensitive`, and the sample has a `grant`. The services are a phone notification (`notify.mobile_app_<device>`), one that takes no target (`scene.apply`), an integration's own service (`zwave_js.set_lock_usercode`), one whose data reaches past its target (`media_player.play_media`, `assist_satellite.announce`, `camera.snapshot`, `camera.record`, `image.snapshot`) and one that hands text to an agent (`conversation.process`) | an admin grants these by name; they are never granted by default |
| `internet` hosts are bare host names, and the sample has a `grant` | no outside site is reachable unless an admin allows it by name |
| Every call appears in a preview action or a check's `call` | each permission is exercised or tested |
| A service from a non-core integration names it in `requires` | the regression run skips samples whose integration is absent |

## Checks

`{ "when": "...", "then": "...", "call"?: "domain.service", "target"?: "entity_id", "forbid"?: "domain.service" }`

`when` and `then` are short sentences a tester can follow. `call` (with `target`) says the step must call that service; it must be in `access.calls`. `forbid` says the app must never call that service; it must not be in `access.calls`. Every `build` sample with calls has at least one check with `call`; most have one with `forbid` or about what it must not touch. `refuse` checks say what the builder answers and that it builds nothing.

## Preview

The preview is data that the demo draws with Home Assistant-style cards. It is a working mock: buttons change the preview's state and record the service call the real app would make.

```json
"preview": {
  "state": { "kitchen": true, "target": 21 },
  "tick": { "washer_left": -1 },
  "cards": [ { "title": "Lights on", "widgets": [ { "type": "rows", "items": [ ... ] } ] } ]
}
```

| Field | Meaning |
|---|---|
| `state` | the preview's values: numbers, strings, booleans, and arrays for checklists and countdowns |
| `tick` | optional: each second, add the delta to that numeric key, stopping at 0 |
| `cards` | one or more cards; each `{ "title"?, "show"?, "widgets": [...] }` |

### Text, values and conditions

| Form | Where | Meaning |
|---|---|---|
| `{key}` | any text | the state value |
| `{key\|mmss}`, `{key\|hm}`, `{key\|fixed0}`, `{key\|fixed1}`, `{key\|fixed2}`, `{key\|pct}`, `{key\|onoff}` | any text | formatted: seconds as `m:ss`, seconds as `h:mm`, decimals, percent, On or Off |
| `{=expr}`, `{=expr\|fixed1}` | any text | an expression's value, optionally formatted |
| `$key` | a value, `bind`, a condition | the state value itself |
| `=expr` | a value or condition | an expression |
| `!$key` | a condition | not |

Expressions: numbers, state keys, `+ - * / %`, parentheses, `< <= > >= == !=`, `&& || !`, `cond ? a : b`, and `min max round floor ceil abs`. Booleans count as 1 and 0, so `{=kitchen + porch} on` counts lights.

### Actions

`{ "call"?: "light.turn_off", "target"?: "light.kitchen" | [...], "data"?: { ... }, "do"?: [ops], "toast"?: "text" }`

The demo shows the call it would make. `call` must be in `access.calls`; each `target` must be read or owned. `data` values may be literals, `$key` (the state value) or `=expr` (an expression, evaluated when the action runs). Ops change the preview's state:

| Op | Effect |
|---|---|
| `{ "set": "key", "to": value }` | set; `value` may be `$other` or `=expr` |
| `{ "toggle": "key" }` | flip a boolean |
| `{ "add": "key", "by": 1, "min"?: 0, "max"?: 10 }` | add, clamped |
| `{ "clear_done": "key" }` | remove done items from a checklist |

### Widgets

Every widget and item may carry `show` (a condition). Unknown types and fields are errors.

| `type` | Fields | Draws |
|---|---|---|
| `tile` | `icon`, `name`, `state`, `on`?, `tone`?, `feature`?, `action`? | one entity tile; `on` lights the icon; `feature` adds a trend, bar, mode chips or slider under it (below) |
| `rows` | `items`: `{ icon, name, sub?, state?, toggle?, action?, tone? }`, `limit`?, `empty`? | entity rows; `toggle` is `$key` of a boolean, and the row's `action` runs on switching; `limit` shows that many and a button for "N more"; `empty` is the text shown with a tick when no row applies |
| `buttons` | `items`: `{ label, icon?, action, style? }` | a row of buttons; `style` is `primary`, `plain` or `danger` |
| `stats` | `items`: `{ label, value, unit? }` | big numbers in a row |
| `bars` | `items`: `{ label, value, max, unit?, sub?, tone? }`, `sort`?, `warn_below`?, `error_below`?, `limit`?, `empty`? | horizontal bars; `sort` is `asc` or `desc`; `tone: "auto"` turns yellow under `warn_below` and red under `error_below` (default half and a quarter of `max`); `sub` is a second line under the label; `limit` and `empty` as for `rows` |
| `chart` | `kind` (`bars` or `line`), `labels`, `values` or `series`, `unit`, `now`?, `stack`?, `ref`?, `bands`?, `compare`?, `group`?, `agg`? | one series over time, or 2 to 6 in `series`; `now` marks an index; the extensions are below |
| `gauge` | `label`, `value`, `min`, `max`, `unit` | a dial |
| `stepper` | `label`, `bind`, `step`, `min`, `max`, `unit`, `action` | minus and plus around a value; the action runs after each step |
| `slider` | `label`, `bind`, `min`, `max`, `step`, `unit`, `action` | a slider; the action runs on release |
| `choice` | `label`?, `bind`, `options`: `{ value, label }`, `action` | segmented buttons |
| `checklist` | `bind` (array of `{ text, done }`), `add`?: `{ placeholder, action }`, `clear`?: `{ label, action }`, `toggle_action`? | a to-do list; `$input` in an action's data is the typed text, `$item` the ticked item |
| `agenda` | `items`: `{ time, title, sub?, icon? }` | a timeline or log |
| `text` | `text` | a muted paragraph |
| `notice` | `tone` (`info`, `warn`, `error`, `ok`), `text` | a banner |
| `clock` | `format`? (`time` or `datetime`) | the live time |
| `timer` | `label`, `bind` (seconds left), `seconds`, `style`?, `start`?, `cancel`? | a countdown with start and cancel; `style: "bar"` draws it as a shrinking bar instead of a ring |
| `camera` | `name`, `sub`? | a camera frame placeholder; the scene follows the name: door, porch, front or gate draws the porch; drive, garage or car the driveway; garden, yard, patio or pool the garden; room, nursery, kitchen or pet an interior; anything else a house. The frames of one wall differ |
| `form` | `fields`: `{ label, bind, kind, options? }`, `submit`: `{ label, action }` | inputs; `kind` is `text`, `number`, `date`, `time` or `select` |
| `table` | `columns`, `rows` | a small table |
| `compute` | `inputs`: `{ label, bind, unit?, step? }`, `outputs`: `{ label, expr, unit?, digits? }` | live formulas, for tools such as a tip calculator |
| `calculator` | none | a keypad calculator |
| `countdown` | `bind` (array of `{ name, date }`), `add`? | days left to each date |
| `stopwatch` | none | start, lap, reset |
| `dice` | `sides`?, `count`? | roll dice |
| `picker` | `label`, `options` | pick one at random |
| `notes` | `bind`, `placeholder` | a text area |
| `tally` | `items`: `{ label, bind }`, `action`? | counters with minus and plus |

### Graphic widgets

Use these wherever the data has a shape worth seeing; a preview that is only rows and buttons is the exception.

| `type` | Fields | Draws |
|---|---|---|
| `thermostat` | `label`, `current`, `bind` (target), `min`, `max`, `step`, `unit`, `mode`?, `hvac`?, `sub`?, `presets`?, `action`? | Home Assistant's round thermostat dial: the target arc, the current temperature, plus and minus; `mode` (`heat`, `cool`, `auto`, `off`, or `$key`) colours it; `hvac` (`heating`, `cooling`, `idle`, `off`, `drying`, `fan`, or `$key`) adds the action line such as "Heating to 21"; `sub` is a second line; `presets` is `{ bind, options: { value, label }[], action? }`, chips under the dial |
| `flow` | `nodes`: `{ id, icon, label, value, unit?, pos }`, `links`: `{ from, to, value }`, `unit`?, `threshold`?, `devices`? | an energy-distribution diagram with moving dots on each link, faster for bigger values; `pos` is `center`, `top`, `bottom`, `left`, `right`, `top_left`, `top_right`, `bottom_left` or `bottom_right`; one node is `center`; a link or node at 0 is drawn grey and still; values are in `unit` (default `W`) and shown in kW from `threshold` (default 1000) up; `devices` is up to 4 `{ icon, label, value, unit? }` circles on the bottom row, fed from the centre node, so no node sits at `bottom` |
| `heatmap` | `rows`, `columns`, `values` (one array per row), `unit` | a grid shaded by value, such as use by hour and weekday |
| `rings` | `items` (1 to 4): `{ label, value, max, unit?, sub?, tone? }` | progress rings, such as a wash cycle or battery levels |
| `floorplan` | `rooms`: `{ name, x, y, w, h, on?, value?, tone?, action? }`, `select`? | a plan on a 12 by 8 grid; rooms do not overlap; `on` lights a room, `value` shows a reading and takes text with `{}` refs, `$key` or `=expr`, a tap runs `action`; `select` is a state key holding an array of room names: a tap then ticks or unticks the room, and no room has an `action` |
| `weather` | `condition`, `temp`, `unit`, `sub`?, `forecast`?: `{ day, condition, hi, lo }`, `hourly`?: `{ time, condition, temp, rain? }`, `ranges`?, `sunrise`?, `sunset`? | a drawn sky for the condition and a forecast strip; conditions are Home Assistant's (`sunny`, `clear-night`, `partlycloudy`, `cloudy`, `rainy`, `pouring`, `snowy`, `snowy-rainy`, `fog`, `hail`, `lightning`, `lightning-rainy`, `windy`, `windy-variant`, `exceptional`) |
| `zones` | `items`: `{ name, icon, people }` | zone bubbles with each person's initials inside |
| `media` | `title`, `artist`, `sub`?, `bind` (playing), `duration`?, `position`?, `play`?, `pause`?, `next`?, `prev`? | a now-playing card with generated artwork, a progress bar and controls; `bind` and `position` are bare state key names (`playing`, not `$playing`) and `duration` is seconds |

| `sankey` | `nodes`: `{ id, label }`, `links`: `{ from, to, value }`, `unit`?, `other`? | where a quantity goes: nodes in columns and ribbons sized by value, such as energy from sources to uses or water to rooms. Links only go forward (no loops), at most 4 columns, 8 nodes and 24 links, and every node has a link. A link with a zero or missing value is dropped. Where a node takes in more than its links send on, the rest is drawn as a grey `other` node (label `other`, default "Other"; `""` turns it off). A ribbon shows `from to to: value (share)` on hover |
| `room` | `items` (1 to 8): `{ name, icon?, temp?, humidity?, lights?, doors?, presence?, toggles?, action?, show? }`, `unit`? | one card per room: temperature (in `unit`, default °C), humidity, the number of lights on and doors open (0 reads Off and Closed), a presence line from a condition, and up to 2 quick toggles `{ icon, label, bind, action? }` on boolean state; a tap on the header runs `action`. Readings are numbers, `$key` or `=expr` |
| `schedule` | `bind`, `sunrise`?, `sunset`?, `action`? | editable on and off slots from a state array of 1 to 6 `{ days, from, to, on, name? }`: `days` are `mon` to `sun`, `from` and `to` are `HH:MM`, `sunrise` or `sunset`, with an offset such as `sunset-30` (up to 180 minutes); `on` is the slot's switch. It draws day chips (every day, weekdays, weekend, custom), time fields, a 24-hour strip with draggable handles and the sun's marks (`sunrise` and `sunset` as `HH:MM`, default 06:30 and 19:30); `action` runs after each change |
| `calendar` | `calendars`: `{ id, label, color?, icon? }`, `events`: `{ title, calendar, day?, start?, end?, all_day?, sub?, show? }`, `view`?, `now`?, `next`? | a day timeline with a now line, a week of 7 day columns that folds into a list when narrow, and a list; `view` is `day`, `week` or `list` (the person can switch). `day` is the offset from today (0 to 45), `start` and `end` are `HH:MM` (a timed event needs `start`; with no `end` it runs an hour), `all_day` events take no `start`. Each calendar has a colour from `blue`, `orange`, `aqua`, `yellow`, `magenta`, `green`, `violet`, `red`, `grey` (default by order), 1 to 8 of them; a legend shows when there are 2 or more. `now` fixes the clock as `HH:MM` for a stable preview; `next` adds one "next event" line per calendar. Titles and `sub` take `{}` refs |
| `sun` | `sunrise`, `sunset`, `dawn`?, `dusk`?, `noon`?, `now`? | the sun's arc over the day with the sun's place now, a headline ("Sun sets in 3 h 10 min"), daylight length and a row of times; all `HH:MM` and in order dawn, sunrise, noon, sunset, dusk; `now` fixes the clock |

### Extensions

`tile` `feature` is tagged by `kind`:

| `kind` | Fields | Draws |
|---|---|---|
| `trend` | `values` (4 to 48 numbers, the last is now), `unit`? | a sparkline under the tile with the low and high; each point shows its value on hover |
| `bar` | `value`, `max`, `unit`?, `tone`? | a level bar; `tone` is `auto`, `info`, `warn`, `error` or `ok` |
| `modes` | `bind`, `options`: `{ value, label }`, `action`? | mode chips under the tile, at least 2; the state is one of the values |
| `slider` | `bind`, `min`, `max`, `step`, `unit`, `action`? | a slider under the tile; the action runs on release |

`chart`:

| Field | Meaning |
|---|---|
| `series` | `{ label, values }`, 2 to 6, in place of `values`; one value per label; categorical colours in fixed order and a legend |
| `stack` | bars only, with `series`: stack the series (2 px gaps, rounded top); the hover shows each series and the total |
| `ref` | `{ value, label? }`, a reference line such as a target or average, labelled at its right end |
| `bands` | up to 4 `{ from?, to?, tone }` shaded ranges (`from` below `to`, no overlaps), for one series: values inside a band take its tone, and the legend names each band |
| `compare` | `{ label?, values }`, a previous-period overlay: a tick on each bar or a thin line; one value per label |
| `group` | `day`, `week` or `month`: the labels are dates `YYYY-MM-DD`, oldest first, one per day, and the person can switch the grouping; `agg` is `sum` (default) or `avg` for the folded values |

`weather` extras: `hourly` is 2 to 24 `{ time, condition, temp, rain? }` (a scrolling strip with an icon, a temperature curve and the chance of rain 0 to 100; the night icon shows outside `sunrise` and `sunset`, which are `HH:MM` and need `hourly`); `ranges: true` draws the forecast as range bars on one scale instead of a strip, and needs a forecast of 2 or more days.

`rows` and `bars` take `limit` (2 to 20) and `empty`. Over the limit the list shows a button reading "N more" that opens the rest; with no items `empty` is shown with a tick (for example "No batteries are low"), so a list that matches nothing says so.

Charts draw with a gradient fill and show each value on hover and on focus. Bars start at zero; a line whose values sit well away from zero, such as a freezer at -18 or a colour temperature of 2200 to 6000, uses a tight axis on round steps so its shape shows. Colour comes from the documented categorical palette, checked on the dark and light card surfaces.

## Icons

`home bolt map list clock grid check lock shield send washer dryer person wifi bulb plus edit bell calc globe battery thermo cal cart timer swap flag sun moon cloudsun sliders books fan snow drop leaf sprinkler paw car plug solar router tv speaker music play camera door window garage key wrench filter trash gift star heart dice stopwatch note chart gauge phone tablet pool plant rain fire bed coffee fork package power vacuum fridge oven blinds air fuel gamepad baby school coin trophy fish bird`
