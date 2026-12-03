import { label } from "./util.js";

const root = document.getElementById("app");
await ha.ready;
ha.ui.render(root, {
  cards: [
    {
      title: "Laundry",
      widgets: [
        { type: "tile", entity: "light.kitchen", icon: "bulb", action: { call: "light.turn_off", target: "light.kitchen" } },
        { type: "tile", entity: "sensor.washer_power", icon: "bolt" },
        {
          type: "buttons",
          items: [
            {
              label: "Start",
              icon: "timer",
              action: { call: "timer.start", target: "timer.ab_laundry_timer_washer", data: { duration: "00:45:00" } },
            },
          ],
        },
        { type: "stats", state: { power: "sensor.washer_power", mode: "eco" } },
      ],
    },
  ],
});

await ha.call("timer", "cancel", {}, "timer.ab_laundry_timer_washer");
await ha.call("notify", "mobile_app_pixel", { message: label(45) });
await ha.store.set("history", label(1));
const forecast = await ha.fetch("https://api.example.com/v1/forecast");
setTimeout(() => ha.ui.toast(ha.ui.icon("bolt") ? "done" : "no icon"), 1000);
console.log(forecast.status);
