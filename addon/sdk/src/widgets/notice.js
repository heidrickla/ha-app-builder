/* notice: a banner in one of four tones. */
const NOTICE_IC = { info: 'bell', ok: 'check', warn: 'bell', error: 'x' };
defineWidget('notice', {
  skeleton: 'lines',
  fields: { tone: TONES, text: 'str' },
  req: ['tone', 'text'],
  draw: (m, c) => `<div class="ab-notice" role="${m.tone === 'error' ? 'alert' : 'note'}" style="--c:${TONE[m.tone]}">${ic(NOTICE_IC[m.tone], 'sm')}<span>${c.tx(m.text)}</span></div>`,
});
