import * as helpers from "./helpers/shapes.js";
import { size } from "./helpers/shapes.js";
export { size as measure } from "./helpers/shapes.js";

const fetch = (what) => `fetched ${what}`;
function render(location, top) {
  return `${location}:${top}:${fetch("x")}`;
}
await ha.ready;
const history = [];
history.push(render("a", "b"));
const open = (n) => n + helpers.size(history);
console.log(open(size(history)));
const cb = () => undefined;
setTimeout(cb, 10);
const frames = [];
frames.push(1);
class Reel {
  constructor() {
    this.frames = frames;
  }
}
const reel = new Reel();
console.log(reel.frames.length, reel["frames"], window.length);
const RTCPeerConnection = class {};
console.log(new RTCPeerConnection());
const doc = { write: (t) => t, srcset: "" };
console.log(doc.write("x"), document.title, [1, 2][0]);
const peers = (window) => window.RTCPeerConnection;
console.log(peers({}));
