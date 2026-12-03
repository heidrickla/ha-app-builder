/* Icons: a registry filled by the composer's script with the icons the app uses; ha.ui.icon returns an <svg>. */
const iconSet = Object.create(null);
const iconMissing = new Set();

function registerIcons(map) {
  if (!map || typeof map !== 'object') return;
  for (const [k, v] of Object.entries(map)) if (typeof v === 'string') iconSet[k] = v;
}

function iconInner(name) {
  if (iconSet[name]) return iconSet[name];
  if (name && !iconMissing.has(name)) { iconMissing.add(name); diag('warn', `Icon "${name}" is not in the icon set.`); }
  return iconSet.dot || '<circle cx="12" cy="12" r="3"/>';
}

const ic = (name, cls = '') => `<svg class="ab-ic ${cls ? `ab-${cls}` : ''}" viewBox="0 0 24 24" aria-hidden="true">${iconInner(name)}</svg>`;

function iconApi(name) {
  const t = document.createElement('template');
  t.innerHTML = ic(String(name));
  return t.content.firstElementChild;
}

const entityIcon = (domain, deviceClass) => {
  const byClass = { battery: 'battery', temperature: 'thermo', humidity: 'drop', power: 'bolt', energy: 'bolt', voltage: 'bolt', current: 'bolt', illuminance: 'sun', motion: 'person', occupancy: 'person', presence: 'person', door: 'door', window: 'window', garage: 'garage', garage_door: 'garage', gate: 'door', lock: 'lock', smoke: 'fire', moisture: 'drop', connectivity: 'wifi', plug: 'plug', outlet: 'plug', pressure: 'gauge', gas: 'fire', water: 'drop', tv: 'tv', speaker: 'speaker', receiver: 'speaker', shutter: 'blinds', blind: 'blinds', curtain: 'blinds', awning: 'blinds', damper: 'air' };
  if (deviceClass && byClass[deviceClass]) return byClass[deviceClass];
  return {
    light: 'bulb', switch: 'power', fan: 'fan', cover: 'blinds', lock: 'lock', climate: 'thermo', media_player: 'speaker', camera: 'camera', person: 'person', device_tracker: 'phone',
    weather: 'cloudsun', sun: 'sun', sensor: 'gauge', binary_sensor: 'dot', timer: 'timer', calendar: 'cal', todo: 'list', input_boolean: 'power', input_number: 'sliders', number: 'sliders',
    input_select: 'list', select: 'list', counter: 'plus', automation: 'flag', script: 'play', scene: 'star', vacuum: 'vacuum', alarm_control_panel: 'shield', humidifier: 'drop',
    water_heater: 'fire', valve: 'drop', siren: 'bell', button: 'power', input_button: 'power', schedule: 'clock', update: 'package', zone: 'map', event: 'bell', remote: 'tv',
  }[domain] || 'dot';
};
