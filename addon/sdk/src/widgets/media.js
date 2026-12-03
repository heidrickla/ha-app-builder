/* media: a now-playing card with generated artwork, a progress bar and transport controls. */
const MEDIA_PATHS = { prev: '<path d="M6 5v14M19 5L9 12l10 7z"/>', next: '<path d="M18 5v14M5 5l10 7-10 7z"/>', play: '<path d="M7 4.5l12 7.5-12 7.5z"/>', pause: '<path d="M8 5v14M16 5v14"/>' };
const mediaIc = n => `<svg class="ab-ic" viewBox="0 0 24 24" aria-hidden="true">${MEDIA_PATHS[n]}</svg>`;

defineWidget('media', {
  skeleton: 'block',
  fields: { title: 'str', artist: 'str', sub: 'str', bind: 'key', duration: 'num', position: 'key', play: 'act', pause: 'act', next: 'act', prev: 'act' },
  req: ['title', 'artist', 'bind'],
  bindFields: ['bind', 'position'],
  entity: (it, H) => {
    const a = it.attributes || {}, id = it.entity_id, ok = svc => H.callOk(svc);
    const upd = a.media_position_updated_at ? new Date(a.media_position_updated_at).getTime() : null;
    const pk = H.key(id, 'media_position', 'number');
    const live = it.state === 'playing' && upd && Number.isFinite(N(a.media_position)) ? N(a.media_position) + (Date.now() - upd) / 1000 : N(a.media_position);
    H.scope.st[pk] = Number.isFinite(live) ? Math.min(live, N(a.media_duration) || live) : undefined;
    const act = svc => (ok(svc) ? { call: svc, target: id } : undefined);
    return {
      title: lit(a.media_title || it.name), artist: lit(a.media_artist || (it.state === 'off' ? 'Off' : prettify(it.state))), bind: H.key(id, null, 'bool'),
      duration: N(a.media_duration) || undefined, position: Number.isFinite(N(a.media_position)) ? pk : undefined,
      play: act('media_player.media_play'), pause: act('media_player.media_pause'), next: act('media_player.media_next_track'), prev: act('media_player.media_previous_track'),
    };
  },
  draw(m, c) {
    const unav = !!(m._ent && m._ent.unavailable);
    const playing = !!c.st[m.bind], h = hash(c.interp(m.title)) % 360;
    const pos = m.position ? N(c.st[m.position]) : null, bound = c.isBound(m.bind);
    if (playing && m.position) c.ticker(() => { if (bound) return true; const nv = N(c.scope.local[m.position]) + 1; c.scope.setLocal(m.position, nv >= (m.duration || Infinity) ? 0 : nv); return true; });
    const ex = { entity: m.entity, label: c.interp(m.title) };
    const pp = c.h(el => { if (!bound) c.scope.setLocal(m.bind, !playing); c.run(playing ? m.pause : m.play, { ...ex, el }); c.scope.invalidate(); });
    const skip = a => c.h(el => { if (m.position && !c.isBound(m.position)) c.scope.setLocal(m.position, 0); c.run(a, { ...ex, el }); c.scope.invalidate(); });
    return `<div class="ab-media ${unav ? 'ab-unavail' : ''}"><div class="ab-art" style="background:linear-gradient(135deg,hsl(${h} 60% 42%),hsl(${(h + 70) % 360} 55% 28%))">${ic('music')}</div>
      <div style="min-width:0"><div class="ab-ti">${c.tx(m.title)}</div><div class="ab-sub">${unav ? 'Unavailable' : c.tx(m.artist)}</div>${m.sub ? `<div class="ab-faint" style="font-size:12px">${c.tx(m.sub)}</div>` : ''}
      ${pos !== null && m.duration && Number.isFinite(pos) ? `<div class="ab-bar" role="progressbar" aria-label="Position" aria-valuemin="0" aria-valuemax="${m.duration}" aria-valuenow="${Math.round(pos)}" style="margin-top:10px"><i style="width:${clamp(100 * pos / m.duration, 0, 100).toFixed(1)}%"></i></div><div class="ab-tm"><span>${mmss(pos)}</span><span>${mmss(m.duration)}</span></div>` : ''}
      <div class="ab-ctl">${m.prev ? `<button class="ab-round" aria-label="Previous" ${unav ? 'disabled' : ''} data-h="${skip(m.prev)}">${mediaIc('prev')}</button>` : ''}<button class="ab-round ab-primary" aria-label="${playing ? 'Pause' : 'Play'}" ${unav || !(playing ? m.pause : m.play) && bound ? 'disabled' : ''} data-h="${pp}">${mediaIc(playing ? 'pause' : 'play')}</button>${m.next ? `<button class="ab-round" aria-label="Next" ${unav ? 'disabled' : ''} data-h="${skip(m.next)}">${mediaIc('next')}</button>` : ''}<span class="ab-pill ${playing ? 'ab-ok' : ''}">${playing ? 'Playing' : 'Paused'}</span></div></div></div>`;
  },
});
