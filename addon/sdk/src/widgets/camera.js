/* camera: a frame placeholder (the page loads no images from Home Assistant) with a scene chosen from the name. */
function cameraScene(name, c) {
  const n = String(name).toLowerCase(), id = c.id();
  const kind = /porch|front|doorbell|door|entry|hall|gate/.test(n) ? 'porch' : /drive|garage|car|street|carport|road/.test(n) ? 'driveway' : /garden|yard|lawn|patio|back|pool|deck|shed/.test(n) ? 'garden' : /room|nursery|living|kitchen|pet|baby|bed|lounge|den|office|cat|dog|study/.test(n) ? 'room' : 'house';
  const sky = `<defs><linearGradient id="${id}" x1="0" y1="0" x2="0" y2="1"><stop offset="0" stop-color="#1d3340"/><stop offset="1" stop-color="#0b1216"/></linearGradient><radialGradient id="${id}g" cx=".5" cy=".5" r=".5"><stop offset="0" stop-color="#ffd27a" stop-opacity=".55"/><stop offset="1" stop-color="#ffd27a" stop-opacity="0"/></radialGradient></defs>`;
  const scenes = {
    porch: `<rect width="320" height="180" fill="#16222a"/><rect x="0" y="0" width="320" height="132" fill="#1c2c35"/>
      <path d="M0 18h320M0 40h320M0 62h320M0 84h320M0 106h320" stroke="#24363f" stroke-width="1"/>
      <rect x="116" y="26" width="88" height="106" rx="3" fill="#0f181d" stroke="#3b525e" stroke-width="2"/><rect x="126" y="36" width="68" height="40" rx="2" fill="#16262e" stroke="#2f444f"/><rect x="126" y="82" width="68" height="44" rx="2" fill="#16262e" stroke="#2f444f"/><circle cx="188" cy="86" r="3" fill="#c9b27c"/>
      <circle cx="232" cy="52" r="46" fill="url(#${id}g)"/><rect x="226" y="40" width="12" height="22" rx="3" fill="#ffe4a8"/><rect x="60" y="62" width="30" height="40" rx="2" fill="#223540"/>
      <path d="M96 132h128v10H96zM84 142h152v10H84z" fill="#2a3b45"/><path d="M0 152h320v28H0z" fill="#111b21"/><rect x="132" y="156" width="56" height="12" rx="3" fill="#1d2b33"/>`,
    driveway: `<rect width="320" height="180" fill="#101a20"/><rect width="320" height="70" fill="#16242c"/>
      <rect x="150" y="30" width="130" height="64" fill="#223540" stroke="#3b525e"/><rect x="162" y="44" width="106" height="50" fill="#0f181d" stroke="#3b525e"/><path d="M162 56h106M162 68h106M162 80h106" stroke="#22333c"/>
      <path d="M0 150L110 92h60l150 88H0z" fill="#1a262d"/><path d="M0 180L96 98" stroke="#2a3b45" stroke-width="2"/>
      <g transform="translate(78 108)"><path d="M0 36l8-22c4-8 10-10 18-10h46c8 0 14 3 20 10l12 22v14H0z" fill="#2c4250"/><path d="M14 18h34l-4-10H24z M54 18h36l-10-10H58z" fill="#0f181d"/><circle cx="24" cy="50" r="9" fill="#0b1114" stroke="#3b525e" stroke-width="2"/><circle cx="84" cy="50" r="9" fill="#0b1114" stroke="#3b525e" stroke-width="2"/><rect x="104" y="30" width="8" height="5" rx="2" fill="#ffd27a" opacity=".9"/></g>
      <circle cx="40" cy="30" r="2" fill="#e8f5e9" opacity=".7"/><circle cx="90" cy="18" r="1.6" fill="#e8f5e9" opacity=".6"/>`,
    garden: `<rect width="320" height="180" fill="url(#${id})"/><circle cx="262" cy="34" r="14" fill="#e8eaf6" opacity=".85"/><circle cx="268" cy="30" r="12" fill="#16242c"/>
      <path d="M0 108h320v72H0z" fill="#13261d"/><path d="M0 108q80-18 160-6t160-4v20H0z" fill="#183226" opacity=".8"/>
      <g stroke="#2c4a3a" stroke-width="3"><path d="M10 96v36M40 96v36M70 96v36M100 96v36M130 96v36"/></g><path d="M0 104h140M0 122h140" stroke="#2c4a3a" stroke-width="2"/>
      <g transform="translate(206 38)"><rect x="22" y="48" width="9" height="46" fill="#2b2118"/><circle cx="26" cy="36" r="30" fill="#1d4130"/><circle cx="8" cy="52" r="20" fill="#18382a"/><circle cx="46" cy="54" r="19" fill="#18382a"/></g>
      <rect x="150" y="84" width="44" height="30" fill="#2a3b45" stroke="#3b525e"/><path d="M146 84l26-16 26 16z" fill="#33495a"/><path d="M0 150q90 12 200 6t120 14v10H0z" fill="#0f1b15"/>`,
    room: `<rect width="320" height="180" fill="#1a2128"/><rect y="124" width="320" height="56" fill="#141b20"/>
      <rect x="196" y="22" width="88" height="70" rx="3" fill="#0f2430" stroke="#3b525e" stroke-width="2"/><path d="M240 22v70M196 57h88" stroke="#3b525e" stroke-width="2"/><circle cx="214" cy="38" r="2" fill="#e8f5e9" opacity=".7"/><circle cx="262" cy="70" r="1.6" fill="#e8f5e9" opacity=".6"/>
      <rect x="24" y="84" width="150" height="48" rx="10" fill="#2a3a46"/><rect x="24" y="68" width="150" height="26" rx="10" fill="#324554"/><rect x="14" y="88" width="20" height="44" rx="8" fill="#2a3a46"/><rect x="164" y="88" width="20" height="44" rx="8" fill="#2a3a46"/>
      <circle cx="104" cy="112" r="9" fill="#3a2f2a"/><path d="M96 108l-4-9 8 4M112 108l4-9-8 4" fill="#3a2f2a"/>
      <rect x="40" y="36" width="52" height="22" rx="2" fill="#223540"/><circle cx="296" cy="50" r="36" fill="url(#${id}g)" opacity=".5"/><path d="M290 96v28" stroke="#3b525e" stroke-width="3"/><path d="M280 96h22l-4-16h-14z" fill="#ffe4a8" opacity=".85"/>`,
    house: `<rect width="320" height="180" fill="url(#${id})"/><path d="M0 140h320v40H0z" fill="#152027"/><path d="M90 140V80l50-34 50 34v60z" fill="#22323b" stroke="#3b525e"/><rect x="128" y="100" width="24" height="40" fill="#0f181d" stroke="#3b525e"/><circle cx="196" cy="92" r="5" fill="#ffd27a" opacity=".85"/><circle cx="196" cy="92" r="16" fill="#ffd27a" opacity=".12"/><path d="M232 140c8-30 30-30 38 0" fill="#1a272e"/>`,
  };
  return `<svg viewBox="0 0 320 180" preserveAspectRatio="xMidYMid slice" aria-hidden="true" data-scene="${kind}">${sky}${scenes[kind]}<rect width="320" height="180" fill="#0b1216" opacity=".12"/></svg>`;
}

defineWidget('camera', {
  skeleton: 'block',
  fields: { name: 'str', sub: 'str' },
  req: ['name'],
  entity: it => ({ name: lit(it.name), _unav: it.unavailable }),
  draw(m, c) {
    const unav = !!(m._ent && m._ent.unavailable);
    c.ticker(() => { for (const n of c.scope.host.querySelectorAll('[data-clock="stamp"]')) n.textContent = fmtDate(new Date(), { year: 'numeric', month: '2-digit', day: '2-digit', hour: '2-digit', minute: '2-digit', second: '2-digit', hour12: hour12() }); return false; });
    return `<div class="ab-cam ${unav ? 'ab-unavail' : ''}" role="img" aria-label="${esc(`Camera ${c.interp(m.name)}${unav ? ', unavailable' : ''}`)}">${cameraScene(c.interp(m.name), c)}
      ${unav ? '<span class="ab-live ab-off">Unavailable</span>' : '<span class="ab-live">LIVE</span>'}<span class="ab-nm">${c.tx(m.name)}${m.sub ? ` · ${c.tx(m.sub)}` : ''}</span><span class="ab-ts" data-clock="stamp">${esc(fmtDate(new Date(), { year: 'numeric', month: '2-digit', day: '2-digit', hour: '2-digit', minute: '2-digit', second: '2-digit', hour12: hour12() }))}</span></div>`;
  },
});
