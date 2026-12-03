/* Widget configuration is checked against its type's schema when drawn; a bad one becomes a red card naming the field and the fix. */
const WIDGETS = Object.create(null);

function defineWidget(type, def) { WIDGETS[type] = def; }

const COMMON = { show: 'cond', entity: 'str' };
const ACTION_FIELDS = { call: 'str', target: 'str|arr', data: 'obj', do: 'arr', toast: 'str', confirm: 'str', undo: 'bool' };
const OP_KEYS = { set: ['set', 'to'], toggle: ['toggle'], add: ['add', 'by', 'min', 'max'], clear_done: ['clear_done'] };

const typeName = v => (v === null ? 'null' : Array.isArray(v) ? 'an array' : typeof v === 'object' ? 'an object' : typeof v === 'string' ? 'text' : typeof v === 'number' ? 'a number' : typeof v === 'boolean' ? 'true or false' : typeof v);

const BASE = {
  str: v => typeof v === 'string', num: v => typeof v === 'number' && Number.isFinite(v), bool: v => typeof v === 'boolean',
  val: v => typeof v === 'string' || typeof v === 'number' || typeof v === 'boolean', cond: v => typeof v === 'string' || typeof v === 'boolean',
  key: v => typeof v === 'string' && v.length > 0, any: () => true, arr: v => Array.isArray(v), obj: v => v && typeof v === 'object' && !Array.isArray(v),
  act: v => v && typeof v === 'object' && !Array.isArray(v),
};
const BASE_WORDS = { str: 'text', num: 'a number', bool: 'true or false', val: 'text, a number or true or false', cond: 'a condition', key: 'a state key', arr: 'an array', obj: 'an object', act: 'an action object', any: 'any value' };

/* Returns the first problem as `field "path": ...` or null. */
function checkSpec(spec, v, path, st) {
  if (typeof spec === 'string') {
    const alts = spec.split('|');
    if (alts.some(a => BASE[a](v))) {
      if (alts.includes('act') && BASE.act(v) && !Array.isArray(v) && typeof v === 'object') return checkAction(v, path, st);
      return null;
    }
    return `field "${path}": expected ${alts.map(a => BASE_WORDS[a]).join(' or ')}, got ${typeName(v)}. Use ${alts.map(a => BASE_WORDS[a]).join(' or ')}.`;
  }
  if (Array.isArray(spec)) {
    if (spec.includes(v)) return null;
    return `field "${path}": ${JSON.stringify(v)} is not allowed. Use one of ${spec.join(', ')}.`;
  }
  if (spec.list) {
    if (!Array.isArray(v)) return `field "${path}": expected an array, got ${typeName(v)}. Use a list of ${spec.what || 'items'}.`;
    if (spec.min !== undefined && v.length < spec.min) return `field "${path}": has ${v.length} item${v.length === 1 ? '' : 's'}; at least ${spec.min} needed. Add more.`;
    if (spec.max !== undefined && v.length > spec.max) return `field "${path}": has ${v.length} items; at most ${spec.max} allowed. Remove some.`;
    for (let i = 0; i < v.length; i++) { const p = checkObject(spec.list, spec.req || [], v[i], `${path}[${i}]`, st, spec.noEntity); if (p) return p; }
    return null;
  }
  if (spec.obj) {
    if (!BASE.obj(v)) return `field "${path}": expected an object, got ${typeName(v)}. Use an object with ${Object.keys(spec.obj).join(', ')}.`;
    return checkObject(spec.obj, spec.req || [], v, path, st, true);
  }
  if (spec.arr !== undefined) {
    if (!Array.isArray(v)) return `field "${path}": expected an array, got ${typeName(v)}. Use a list.`;
    if (spec.min !== undefined && v.length < spec.min) return `field "${path}": has ${v.length} item${v.length === 1 ? '' : 's'}; at least ${spec.min} needed. Add more.`;
    if (spec.max !== undefined && v.length > spec.max) return `field "${path}": has ${v.length} items; at most ${spec.max} allowed. Remove some.`;
    for (let i = 0; i < v.length; i++) { const p = checkSpec(spec.arr, v[i], `${path}[${i}]`, st); if (p) return p; }
    return null;
  }
  return null;
}

function checkObject(fields, req, o, path, st, noEntity) {
  if (!BASE.obj(o)) return `field "${path}": expected an object, got ${typeName(o)}.`;
  const allowed = noEntity ? fields : { ...COMMON, ...fields };
  for (const k of Object.keys(o)) {
    if (!(k in allowed)) return `field "${path ? `${path}.` : ''}${k}": is not a field here. Use ${Object.keys(allowed).filter(x => x !== 'show' && x !== 'entity').join(', ')}.`;
    const p = checkSpec(allowed[k], o[k], `${path ? `${path}.` : ''}${k}`, st);
    if (p) return p;
  }
  return null;
}

function checkAction(a, path, st) {
  for (const k of Object.keys(a)) {
    if (!(k in ACTION_FIELDS)) return `field "${path}.${k}": is not an action field. Use call, target, data, do, toast, confirm, undo.`;
    const p = checkSpec(ACTION_FIELDS[k], a[k], `${path}.${k}`, st);
    if (p) return p;
  }
  if (a.call !== undefined && !/^[a-z_]+\.[a-z0-9_]+$/.test(a.call)) return `field "${path}.call": "${a.call}" is not domain.service. Use a service such as light.turn_off.`;
  for (let i = 0; i < (a.do || []).length; i++) {
    const op = a.do[i], opKey = op && Object.keys(OP_KEYS).find(k => k in op);
    if (!opKey) return `field "${path}.do[${i}]": is not an op. Use set, toggle, add or clear_done.`;
    for (const k of Object.keys(op)) if (!OP_KEYS[opKey].includes(k)) return `field "${path}.do[${i}].${k}": is not a field of ${opKey}. Use ${OP_KEYS[opKey].join(', ')}.`;
    if (typeof op[opKey] !== 'string') return `field "${path}.do[${i}].${opKey}": expected a state key.`;
    if (st && st.isBound(op[opKey])) return `field "${path}.do[${i}].${opKey}": "${op[opKey]}" mirrors an entity, so an op cannot change it. Use a local key, or call a service.`;
  }
  return null;
}

/* The widget-level check: structure first, then that each entity exists, then required fields after defaults merge. */
function validateConfig(def, type, cfg, st) {
  if (!BASE.obj(cfg)) return `${type}: the widget must be an object.`;
  const fields = { ...COMMON, ...def.fields, ...(def.extra || {}) };
  for (const k of Object.keys(cfg)) {
    if (k === 'type') continue;
    if (!(k in fields)) return `${type}: field "${k}": is not a field of ${type}. Use ${Object.keys(def.fields).join(', ')}.`;
    const p = checkSpec(fields[k], cfg[k], k, st);
    if (p) return `${type}: ${p}`;
  }
  return null;
}

function entityProblem(id, label, path) {
  if (!isEntityId(id)) return `field "${path}": "${id}" is not an entity id. Use domain.object_id such as light.kitchen.`;
  if (!dataReady()) return null;
  if (store_.states[id]) return null;
  const pool = Object.keys(store_.states);
  const near = nearest(id, pool);
  return `field "${path}": ${id} is not in this app's reads. ${near ? `Use ${near}.` : 'Add it to the app\'s reads.'}`;
}

/* Every `entity` field in a widget (and its items), with its path. */
function entityFields(o, path, out) {
  if (Array.isArray(o)) o.forEach((x, i) => entityFields(x, `${path}[${i}]`, out));
  else if (o && typeof o === 'object') {
    for (const [k, v] of Object.entries(o)) {
      if (k === 'entity' && typeof v === 'string') out.push([v, `${path ? `${path}.` : ''}${k}`]);
      else if (v && typeof v === 'object') entityFields(v, `${path ? `${path}.` : ''}${k}`, out);
    }
  }
  return out;
}

const refCache = new WeakMap();
function widgetRefs(w) {
  if (refCache.has(w)) return refCache.get(w);
  const json = JSON.stringify(w);
  const r = { uses: /"(entity|each)"/.test(json), json };
  refCache.set(w, r);
  return r;
}
