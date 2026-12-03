import { ICONS } from '../icons.js';

export const esc = s => String(s ?? '').replace(/[&<>"']/g, c => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;', "'": '&#39;' }[c]));
// Text from the builder whose only markup is <code>: everything is escaped, then those tags return.
export const codeText = s => esc(s).replace(/&lt;(\/?)code&gt;/g, '<$1code>');
export const $ = id => document.getElementById(id);
export const clamp = (v, lo, hi) => Math.min(hi, Math.max(lo, v));
export const reduced = matchMedia('(prefers-reduced-motion: reduce)').matches;
export const plural = (n, one, many = `${one}s`) => `${n} ${n === 1 ? one : many}`;

// Maps the Material Design icon names that app manifests use onto the bundled icon set.
const MDI = {
  lightbulb: 'bulb', 'lightbulb-on': 'bulb', thermometer: 'thermo', calendar: 'cal', 'calendar-month': 'cal', calculator: 'calc',
  'washing-machine': 'washer', 'tumble-dryer': 'dryer', account: 'person', 'account-group': 'person', timer: 'timer', 'timer-outline': 'timer',
  'solar-power': 'solar', 'lightning-bolt': 'bolt', flash: 'bolt', 'ev-station': 'plug', 'power-plug': 'plug', water: 'drop', 'water-percent': 'drop',
  television: 'tv', 'speaker-wireless': 'speaker', 'weather-sunny': 'sun', 'weather-night': 'moon', 'weather-partly-cloudy': 'cloudsun',
  'weather-rainy': 'rain', snowflake: 'snow', 'robot-vacuum': 'vacuum', 'door-open': 'door', 'garage-variant': 'garage', 'battery-low': 'battery',
  'battery-alert': 'battery', 'home-outline': 'home', 'chart-line': 'chart', 'chart-bar': 'chart', 'gamepad-variant': 'gamepad', 'server-network': 'router',
  'wifi-strength-4': 'wifi', 'speedometer': 'gauge', 'sprinkler-variant': 'sprinkler', 'dog': 'paw', 'cat': 'paw', 'text-box-outline': 'note'
};
export function iconName(n) {
  if (!n) return 'grid';
  const k = String(n).replace(/^mdi:/, '');
  return ICONS[k] ? k : MDI[k] || 'grid';
}
export const ic = (n, cls = '') => `<svg class="ic ${cls}" viewBox="0 0 24 24" aria-hidden="true">${ICONS[iconName(n)] || ICONS.dot}</svg>`;

export function fmtTokens(n) {
  n = Number(n) || 0;
  if (n >= 1e6) return `${(n / 1e6).toFixed(1)}M`;
  if (n >= 1000) return `${(n / 1000).toFixed(n >= 1e5 ? 0 : 1)}k`;
  return String(n);
}
export const fmtCost = (c, cur) => (c == null ? '' : `${Number(c).toFixed(2)} ${cur || 'USD'}`);
export function fmtDuration(s) {
  s = Math.max(0, Math.round(s));
  return s < 60 ? `${s} s` : `${Math.floor(s / 60)} min ${s % 60} s`;
}
export function ago(iso) {
  const t = Date.parse(iso);
  if (!Number.isFinite(t)) return '';
  const s = (Date.now() - t) / 1000;
  if (s < 60) return 'just now';
  if (s < 3600) return `${Math.floor(s / 60)} min ago`;
  if (s < 86400) return `${Math.floor(s / 3600)} h ago`;
  if (s < 86400 * 30) return `${Math.floor(s / 86400)} d ago`;
  return new Date(t).toLocaleDateString();
}
export const clockTime = iso => { const d = new Date(iso); return Number.isFinite(+d) ? d.toLocaleTimeString([], { hour: '2-digit', minute: '2-digit', second: '2-digit' }) : ''; };
export const sentence = s => { s = String(s || '').replace(/_/g, ' '); return s.charAt(0).toUpperCase() + s.slice(1); };
export const paragraphs = t => String(t || '').split(/\n{2,}/).map(p => `<p style="margin:0 0 6px">${esc(p).replace(/\n/g, '<br>')}</p>`).join('');

export const ROWS = ['reads', 'calls', 'owns', 'stores', 'internet', 'sensitive'];
export const ROW_LABEL = { reads: 'Reads', calls: 'Calls', owns: 'Owns', stores: 'Stores', internet: 'Internet', sensitive: 'Sensitive' };
export const accessOf = m => (m && m.access ? m.access : m) || {};
export const rowItems = (m, row) => (accessOf(m)[row] || []);
export const storeText = s => (typeof s === 'string' ? s : `${s.what}, ${s.scope === 'user' ? 'per user' : 'shared'}`);
export const itemText = (row, x) => (row === 'stores' ? storeText(x) : String(x));
