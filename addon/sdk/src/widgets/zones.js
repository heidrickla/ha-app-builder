/* zones: bubbles for places with each person's initials; with `each` over person entities it groups them by zone. */
const PERSON_C = ['#007a9e', '#2e7d32', '#b85c00', '#8353d1', '#c2185b', '#00796b', '#6d4c41'];

/* People are grouped by their state: "home", a zone's name, or away. */
function zoneItems(people, tpl) {
  const zones = Object.values(store_.states || {}).filter(s => s.entity_id.startsWith('zone.') && s.entity_id !== 'zone.home');
  const named = zones.map(z => ({ name: (z.attributes && z.attributes.friendly_name) || z.entity_id.split('.')[1], icon: (z.attributes && z.attributes.icon && /home/.test(z.attributes.icon)) ? 'home' : 'map' }));
  const groups = [{ key: 'home', name: tpl.homeName || 'Home', icon: 'home' }, ...named.map(z => ({ key: z.name.toLowerCase(), name: z.name, icon: z.icon })), { key: 'not_home', name: 'Away', icon: 'map' }];
  return groups.map(g => ({ name: lit(g.name), icon: g.icon, people: people.filter(p => String(p.state).toLowerCase() === g.key).map(p => lit(p.name)) })).filter(g => g.people.length || g.name === lit('Home') || g.name === lit('Away'));
}

defineWidget('zones', {
  skeleton: 'block',
  fields: { items: { list: { name: 'str', icon: 'str', people: { arr: 'str' } }, req: ['name', 'icon', 'people'], noEntity: true, min: 1, what: 'zones' } },
  req: ['items'],
  draw(m, c) {
    return `<div class="ab-zones">${m.items.filter(z => c.cond(z.show)).map(z => {
      const people = z.people.map(p => unlit(p)), n = people.length, size = 112 + Math.min(n, 4) * 16;
      return `<div class="ab-zone ${n ? 'ab-full' : ''}" style="width:${size}px;height:${size}px"><span class="ab-zn">${ic(z.icon, 'sm')}${c.tx(z.name)}</span>${n ? `<span class="ab-ppl">${people.map(p => `<span style="background:${PERSON_C[hash(p) % PERSON_C.length]}" title="${esc(p)}">${esc([...p][0] || '?')}</span>`).join('')}</span>` : '<small>No one</small>'}</div>`;
    }).join('')}</div>`;
  },
});
