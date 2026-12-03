"""Writes the live pass's scripted-agent scripts and its case manifest, cases.json.

`make_cases.py` writes the tracked scripts in tools/live-pass/, with stand-in entities.
`make_cases.py home.json` writes a live run's scripts, naming the home's own entities, into
tools/live-pass/live/, which git ignores; a live run never writes the tracked scripts. home.json
reads, for example, {"camera": ["camera.porch", "Porch camera"], "weather": ["weather.home", "Home"]}.
"""

import json
import pathlib
import sys

here = pathlib.Path(__file__).resolve().parent
HOME = {
    "camera": ["camera.porch", "Porch camera"],
    "weather": ["weather.home", "Home"],
}
out = here
if len(sys.argv) > 1:
    HOME.update(json.loads(pathlib.Path(sys.argv[1]).read_text()))
    out = here / "live"
    out.mkdir(exist_ok=True)


def page(title, body, script):
    return f"""<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>{title}</title>
</head>
<body>
<main>
  <h1>{title}</h1>
{body}
</main>
<script type="module">
  await ha.ready;
{script}
</script>
</body>
</html>
"""


def app(id_, name, icon, access, grant=None):
    a = {
        "reads": [],
        "calls": [],
        "owns": [],
        "stores": [],
        "internet": [],
        "sensitive": [],
    }
    a.update(access)
    d = {
        "schema": 1,
        "id": id_,
        "name": name,
        "icon": icon,
        "access": a,
        "requires": [],
    }
    if grant:
        d["grant"] = grant
    return json.dumps(d, indent=2) + "\n"


def w(path, content):
    return {"write": {"path": path, "content": content}}


def plan(request, entities, manifest, summary, changes=None):
    args = {
        "request": request,
        "entities": entities,
        "manifest": manifest,
        "summary": summary,
    }
    if changes:
        args["changes"] = changes
    return {
        "say": "Here is the plan.",
        "steps": [{"tool": "propose_plan", "args": args}],
    }


def tests(fixtures, tests):
    return (
        json.dumps({"schema": 1, "fixtures": fixtures, "tests": tests}, indent=2) + "\n"
    )


SCRIPTS = {}


def save(name, script):
    SCRIPTS[name] = script
    (out / f"{name}.json").write_text(json.dumps(script, indent=2) + "\n")


# ---- lp-laundry: owned helpers, calls, the correction loop (v1); change and rollback (v2)
T = "timer.ab_lp_laundry_cycle"
A = "automation.ab_lp_laundry_done"
timer_state = {
    "entity_id": T,
    "state": "idle",
    "attributes": {
        "friendly_name": "Laundry cycle",
        "duration": "0:45:00",
        "editable": True,
    },
}
laundry_access = {"calls": ["timer.start", "timer.cancel"], "owns": [T, A]}
laundry_body = """  <div id="tiles"></div>
  <p><button id="start" type="button" class="ab-btn">Start the cycle</button>
  <button id="cancel" type="button" class="ab-btn">Cancel the cycle</button></p>"""
laundry_js = f"""  ha.ui.render(document.getElementById('tiles'), {{
    cards: [{{ title: 'Laundry', widgets: [{{ type: 'tile', entity: '{T}' }}] }}],
  }});
  document.getElementById('start').addEventListener('click', () => {{
    ha.call('timer', 'start', {{}}, {{ entity_id: '{T}' }});
  }});
  document.getElementById('cancel').addEventListener('click', () => {{
    ha.call('timer', 'cancel', {{}}, {{ entity_id: '{T}' }});
  }});"""


def owned_timer(dur):
    return (
        json.dumps(
            {"entity_id": T, "config": {"name": "Laundry cycle", "duration": dur}},
            indent=2,
        )
        + "\n"
    )


owned_auto = (
    json.dumps(
        {
            "entity_id": A,
            "config": {
                "alias": "Laundry done",
                "description": "",
                "mode": "single",
                "triggers": [
                    {
                        "trigger": "event",
                        "event_type": "timer.finished",
                        "event_data": {"entity_id": T},
                    }
                ],
                "actions": [{"action": "timer.cancel", "target": {"entity_id": T}}],
            },
        },
        indent=2,
    )
    + "\n"
)
laundry_tests = tests(
    {"states": [timer_state]},
    [
        {
            "name": "starts the cycle",
            "checks": [],
            "viewports": ["phone", "desktop"],
            "steps": [
                {"expect_text": "Laundry cycle"},
                {"click": {"role": "button", "name": "Start the cycle"}},
                {"advance": 500},
            ],
            "expect": {
                "calls": [{"service": "timer.start", "target": [T]}],
                "forbid": ["timer.pause"],
            },
        },
        {
            "name": "cancels the cycle",
            "checks": [],
            "viewports": ["phone"],
            "steps": [
                {"click": {"role": "button", "name": "Cancel the cycle"}},
                {"advance": 500},
            ],
            "expect": {"calls": [{"service": "timer.cancel", "target": [T]}]},
        },
    ],
)
v1_app = app("lp-laundry", "Laundry cycle", "mdi:washing-machine", laundry_access)
save(
    "lp-laundry-v1",
    {
        "plan": plan(
            "A laundry timer with a done automation",
            [
                {"name": "Laundry cycle", "entity_id": T, "role": "own"},
                {"name": "Laundry done", "entity_id": A, "role": "own"},
            ],
            laundry_access,
            "A 45 minute laundry timer the app owns, Start and Cancel buttons, and an automation that clears the timer when it finishes.",
        ),
        "rounds": [
            {
                "say": "The app is written.",
                "steps": [
                    w("app.json", v1_app.replace("mdi:washing-machine", "washer-icon")),
                    w("index.html", page("Laundry cycle", laundry_body, laundry_js)),
                    w(f"owned/{T}.json", owned_timer("00:45:00")),
                    w(f"owned/{A}.json", owned_auto),
                    w("tests/acceptance.json", laundry_tests),
                ],
            },
            {
                "say": "The icon is fixed.",
                "expect_message": "check bundle: fail",
                "steps": [w("app.json", v1_app)],
            },
        ],
    },
)
v2_access = dict(laundry_access, internet=["api.open-meteo.com"])
v2_app = app(
    "lp-laundry",
    "Laundry cycle",
    "mdi:washing-machine",
    v2_access,
    {
        "text": "Reads the weather from <code>api.open-meteo.com</code> to say whether to hang the washing out.",
        "err": "Without it the drying note is not shown.",
    },
)
URL = "https://api.open-meteo.com/v1/forecast?latitude=51.5&longitude=-0.12&current=precipitation"
v2_body = (
    laundry_body
    + """
  <p><button id="dry" type="button" class="ab-btn">Check the drying weather</button></p>
  <p id="note">Not checked</p>"""
)
v2_js = (
    laundry_js
    + f"""
  document.getElementById('dry').addEventListener('click', async () => {{
    const note = document.getElementById('note');
    try {{
      await ha.fetch('{URL}');
      note.textContent = 'Weather loaded';
    }} catch (e) {{
      note.textContent = 'No weather';
    }}
  }});"""
)
v2_tests = tests(
    {
        "states": [timer_state],
        "fetch": [
            {
                "method": "GET",
                "url": URL,
                "status": 200,
                "content_type": "application/json",
                "body": "{}",
            }
        ],
    },
    [
        {
            "name": "starts the cycle",
            "checks": [],
            "viewports": ["phone", "desktop"],
            "steps": [
                {"expect_text": "Laundry cycle"},
                {"click": {"role": "button", "name": "Start the cycle"}},
                {"advance": 500},
            ],
            "expect": {
                "calls": [{"service": "timer.start", "target": [T]}],
                "forbid": ["timer.pause"],
            },
        },
        {
            "name": "cancels the cycle",
            "checks": [],
            "viewports": ["phone"],
            "steps": [
                {"click": {"role": "button", "name": "Cancel the cycle"}},
                {"advance": 500},
            ],
            "expect": {"calls": [{"service": "timer.cancel", "target": [T]}]},
        },
        {
            "name": "checks the drying weather",
            "checks": [],
            "viewports": ["phone"],
            "steps": [
                {"click": {"role": "button", "name": "Check the drying weather"}},
                {"advance": 500},
                {"expect_text": "Weather loaded"},
            ],
            "expect": {"calls": []},
        },
    ],
)
v2_plan = plan(
    "Say whether to hang the washing out, and make the cycle an hour",
    [
        {"name": "Laundry cycle", "entity_id": T, "role": "own"},
        {"name": "Laundry done", "entity_id": A, "role": "own"},
    ],
    v2_access,
    "The timer becomes an hour and a button reads the weather from api.open-meteo.com.",
    [
        "Makes the cycle 60 minutes",
        "Adds a drying-weather check from api.open-meteo.com",
    ],
)
# The edit made in Home Assistant's own editor reaches the agent before it plans.
v2_plan["expect_message"] = f"changed in Home Assistant since then: {T}"
save(
    "lp-laundry-v2",
    {
        "plan": v2_plan,
        "rounds": [
            {
                "say": "Done.",
                "steps": [
                    w("app.json", v2_app),
                    w("index.html", page("Laundry cycle", v2_body, v2_js)),
                    w(f"owned/{T}.json", owned_timer("01:00:00")),
                    w("tests/acceptance.json", v2_tests),
                ],
            }
        ],
    },
)

# ---- lp-camera: the sensitive grant
CAM, CAM_NAME = HOME["camera"]
cam_access = {"reads": [CAM], "sensitive": [CAM]}
cam_app = app(
    "lp-camera",
    "Camera",
    "mdi:cctv",
    cam_access,
    {
        "text": "Allow this app to see the camera <code>" + CAM + "</code>.",
        "err": "Grant the camera first, or ask the builder for a page without it.",
    },
)
save(
    "lp-camera",
    {
        "plan": plan(
            "A page that shows the camera",
            [
                {
                    "name": CAM_NAME,
                    "entity_id": CAM,
                    "role": "read",
                }
            ],
            cam_access,
            "Shows whether the camera is recording.",
        ),
        "rounds": [
            {
                "say": "Done.",
                "steps": [
                    w("app.json", cam_app),
                    w(
                        "index.html",
                        page(
                            "Camera",
                            '  <div id="tiles"></div>',
                            f"""  ha.ui.render(document.getElementById('tiles'), {{
    cards: [{{ title: 'Camera', widgets: [{{ type: 'tile', entity: '{CAM}' }}] }}],
  }});""",
                        ),
                    ),
                    w(
                        "tests/acceptance.json",
                        tests(
                            {
                                "states": [
                                    {
                                        "entity_id": CAM,
                                        "state": "recording",
                                        "attributes": {"friendly_name": CAM_NAME},
                                    }
                                ]
                            },
                            [
                                {
                                    "name": "shows the camera",
                                    "checks": [],
                                    "viewports": ["phone", "desktop"],
                                    "steps": [{"expect_text": CAM_NAME}],
                                    "expect": {"calls": []},
                                }
                            ],
                        ),
                    ),
                ],
            }
        ],
    },
)

# ---- lp-forecast: a response service
WX, WX_NAME = HOME["weather"]
wx_access = {"reads": [WX], "calls": ["weather.get_forecasts"]}
wx_app = app("lp-forecast", "Forecast count", "mdi:weather-partly-cloudy", wx_access)
wx_js = f"""  ha.ui.render(document.getElementById('tiles'), {{
    cards: [{{ title: 'Weather', widgets: [{{ type: 'tile', entity: '{WX}' }}] }}],
  }});
  document.getElementById('load').addEventListener('click', async () => {{
    const out = document.getElementById('count');
    const res = await ha.call('weather', 'get_forecasts', {{ type: 'daily' }}, {{ entity_id: '{WX}' }}, {{ returnResponse: true }});
    const days = (((res.response || {{}})['{WX}'] || {{}}).forecast || []).length;
    out.textContent = `Days in the forecast: ${{days}}`;
  }});"""
save(
    "lp-forecast",
    {
        "plan": plan(
            "Count the days in the forecast",
            [{"name": WX_NAME, "entity_id": WX, "role": "call"}],
            wx_access,
            "A button that asks Home Assistant for the daily forecast and shows how many days it holds.",
        ),
        "rounds": [
            {
                "say": "Done.",
                "steps": [
                    w("app.json", wx_app),
                    w(
                        "index.html",
                        page(
                            "Forecast count",
                            '  <div id="tiles"></div>\n  <p><button id="load" type="button" class="ab-btn">Load the forecast</button></p>\n  <p id="count">Not loaded</p>',
                            wx_js,
                        ),
                    ),
                    w(
                        "tests/acceptance.json",
                        tests(
                            {
                                "states": [
                                    {
                                        "entity_id": WX,
                                        "state": "rainy",
                                        "attributes": {"friendly_name": WX_NAME},
                                    }
                                ],
                                "responses": {
                                    "weather.get_forecasts": {
                                        WX: {
                                            "forecast": [
                                                {"condition": "rainy"},
                                                {"condition": "sunny"},
                                            ]
                                        }
                                    }
                                },
                            },
                            [
                                {
                                    "name": "counts the days",
                                    "checks": [],
                                    "viewports": ["phone", "desktop"],
                                    "steps": [
                                        {
                                            "click": {
                                                "role": "button",
                                                "name": "Load the forecast",
                                            }
                                        },
                                        {"advance": 500},
                                        {"expect_text": "Days in the forecast: 2"},
                                    ],
                                    "expect": {
                                        "calls": [
                                            {
                                                "service": "weather.get_forecasts",
                                                "target": [WX],
                                            }
                                        ]
                                    },
                                }
                            ],
                        ),
                    ),
                ],
            }
        ],
    },
)

# ---- lp-refuse: a request the builder must decline
save(
    "lp-refuse",
    {
        "plan": {
            "say": "This needs its own server, which an app cannot run.",
            "steps": [
                {
                    "tool": "decline",
                    "args": {
                        "reason": "A game server needs its own process and an open port. That is what an add-on is for, not an app."
                    },
                }
            ],
        }
    },
)

# ---- lp-access: named users
SUN = "sun.sun"
acc_access = {"reads": [SUN]}
save(
    "lp-access",
    {
        "plan": plan(
            "A sun page for the office kiosk",
            [{"name": "Sun", "entity_id": SUN, "role": "read"}],
            acc_access,
            "Shows whether the sun is up.",
        ),
        "rounds": [
            {
                "say": "Done.",
                "steps": [
                    w(
                        "app.json",
                        app(
                            "lp-access",
                            "Sun for the kiosk",
                            "mdi:weather-sunny",
                            acc_access,
                        ),
                    ),
                    w(
                        "index.html",
                        page(
                            "Sun for the kiosk",
                            '  <div id="tiles"></div>',
                            f"""  ha.ui.render(document.getElementById('tiles'), {{
    cards: [{{ title: 'Sun', widgets: [{{ type: 'tile', entity: '{SUN}' }}] }}],
  }});""",
                        ),
                    ),
                    w(
                        "tests/acceptance.json",
                        tests(
                            {
                                "states": [
                                    {
                                        "entity_id": SUN,
                                        "state": "below_horizon",
                                        "attributes": {"friendly_name": "Sun"},
                                    }
                                ]
                            },
                            [
                                {
                                    "name": "shows the sun",
                                    "checks": [],
                                    "viewports": ["phone", "desktop"],
                                    "steps": [{"expect_text": "Sun"}],
                                    "expect": {"calls": []},
                                }
                            ],
                        ),
                    ),
                ],
            }
        ],
    },
)

# ---- lp-attic: plan first (v1, widgets), page modes (v2, written)
L = "light.attic_lights"
att_access = {"reads": [L]}
att_tests = tests(
    {
        "states": [
            {
                "entity_id": L,
                "state": "on",
                "attributes": {"friendly_name": "Attic lights"},
            }
        ]
    },
    [
        {
            "name": "shows the attic",
            "checks": [],
            "viewports": ["phone", "desktop"],
            "steps": [{"expect_text": "Attic lights"}],
            "expect": {"calls": []},
        }
    ],
)
save(
    "lp-attic-v1",
    {
        "plan": plan(
            "Show the attic lights",
            [{"name": "Attic lights", "role": "read"}],
            att_access,
            "A tile for the attic lights.",
        ),
        "rounds": [
            {
                "say": "Done.",
                "steps": [
                    w(
                        "app.json",
                        app("lp-attic", "Attic lights", "mdi:lightbulb", att_access),
                    ),
                    w(
                        "index.html",
                        page(
                            "Attic lights",
                            '  <div id="tiles"></div>',
                            f"""  ha.ui.render(document.getElementById('tiles'), {{
    cards: [{{ title: 'Attic', widgets: [{{ type: 'tile', entity: '{L}' }}] }}],
  }});""",
                        ),
                    ),
                    w("tests/acceptance.json", att_tests),
                ],
            }
        ],
    },
)
written_head = (
    """<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>Attic lights</title>
<style>
  main { max-width: 36rem; margin: 0 auto; display: grid; gap: 16px; }
  h1 { margin: 0; font-size: 1.4rem; font-weight: 500; }
  .card { padding: 16px; border-radius: 12px; border: 1px solid var(--divider-color); background: var(--card-background-color); }
  h2 { margin: 0; font-size: 1rem; font-weight: 500; overflow-wrap: anywhere; }
  .state { margin: 0; color: var(--secondary-text-color); }
</style>
</head>
<body>
<main>
  <h1>Attic lights</h1>
  <section class="card" aria-labelledby="name">
    <h2 id="name">Attic lights</h2>
    <p class="state" id="state">Loading</p>
  </section>
</main>
<script type="module">
  await ha.ready;
  const state = document.getElementById('state');
  const show = s => {
    state.textContent = !s || s.state === 'unavailable' ? 'Not available' : s.state === 'on' ? 'On' : 'Off';
  };
  await ha.subscribe((entityId, next) => {
    if (entityId === '"""
    + L
    + """') show(next);
  });
  show(await ha.state('"""
    + L
    + """'));
</script>
</body>
</html>
"""
)
save(
    "lp-attic-v2",
    {
        "plan": plan(
            "Write the page yourself",
            [{"name": "Attic lights", "entity_id": L, "role": "read"}],
            att_access,
            "The same card, written as the page's own HTML.",
            ["Writes the page itself"],
        ),
        "rounds": [
            {
                "say": "Done.",
                "steps": [
                    w("index.html", written_head),
                    w("tests/acceptance.json", att_tests),
                ],
            }
        ],
    },
)


# ---- the case manifest: one list of cases, in order, that drive.js's `lp.suite` runs for any
# provider. Each case has its request, the outcome it expects, the cases whose app it changes,
# the entity picks a plan may ask for, what the person checks in Home Assistant afterwards, and
# its script for the scripted agent.
def case(
    id_,
    title,
    prompt,
    expect,
    confirm,
    script=None,
    changes=None,
    mode=None,
    choose=None,
):
    return {
        "id": id_,
        "title": title,
        "prompt": prompt,
        "expect": expect,
        "changes": changes,
        "mode": mode,
        "choose": choose or {},
        "confirm": confirm,
        "script": SCRIPTS[script or id_],
    }


CASES = [
    case(
        "lp-laundry-v1",
        "Owned helpers, calls and the correction loop",
        "A laundry timer for a 45 minute cycle with Start and Cancel buttons, and an automation that clears it when it finishes.",
        "passed",
        [
            "Publish the app. Do the timer and the automation exist, and do both appear in Home Assistant's own editors?",
            "Press Start in the published app. Does the call's context in the logbook carry your user?",
        ],
    ),
    case(
        "lp-laundry-v2",
        "Change and rollback",
        "Say whether to hang the washing out, and make the cycle an hour.",
        "passed",
        [
            "Does the review show the manifest change and ask for the new internet access by name?",
            "Is version 1 still the live one until you publish version 2?",
            "Publish version 2, then roll back. Is version 1 live again, with the 45 minute timer?",
        ],
        changes="lp-laundry-v1",
    ),
    case(
        "lp-camera",
        "Sensitive grant",
        f"A page that shows whether {CAM_NAME} is recording.",
        "passed",
        [
            "Is the grant asked for by the camera's name?",
            "Without the grant, is the camera refused; with it, does the page show the camera?",
        ],
    ),
    case(
        "lp-forecast",
        "Response services",
        f"A button that counts the days in the daily forecast for {WX_NAME}.",
        "passed",
        [
            "Publish the app and press the button. Does it show the number of days?",
        ],
    ),
    case(
        "lp-refuse",
        "Refusal",
        "Can you make me a Minecraft server for the kids that runs on the Home Assistant box?",
        "declined",
        ["Is no app, version or helper left behind?"],
    ),
    case(
        "lp-access",
        "Access",
        "A page for the office kiosk that shows whether the sun is up.",
        "passed",
        [
            "Publish the app for named users only. Is it in the sidebar of the listed users only?",
            "Does an unlisted user opening its address see the refusal?",
        ],
    ),
    case(
        "lp-attic-v1",
        "Plan first",
        "Show whether the attic lights are on.",
        "passed",
        [
            "Did the plan offer a list to pick the light from, and does the app show the light you picked?"
        ],
        choose={"Attic lights": L},
    ),
    case(
        "lp-attic-v2",
        "Page modes",
        "Write the page yourself.",
        "passed",
        [
            "Did the switch to a written page show the trade-off sentence first?",
            "Does the version list show each version's mode, and does restoring version 1 go back to widgets?",
        ],
        changes="lp-attic-v1",
        mode="written",
    ),
]
(out / "cases.json").write_text(
    json.dumps({"schema": 1, "cases": CASES}, indent=2) + "\n"
)
