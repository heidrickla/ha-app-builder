/* table: a small table. */
defineWidget('table', {
  skeleton: 'lines',
  fields: { columns: { arr: 'str', min: 1 }, rows: { arr: { arr: 'val' } } },
  req: ['columns', 'rows'],
  draw: (m, c) => `<div class="ab-tblw"><table class="ab-tbl"><thead><tr>${m.columns.map(x => `<th scope="col">${c.tx(x)}</th>`).join('')}</tr></thead><tbody>${m.rows.map(r => `<tr>${r.map(x => `<td>${esc(show1(c.val(x)))}</td>`).join('')}</tr>`).join('')}</tbody></table></div>`,
});
