// Markdown to HTML for changelogs: headings, nested lists, quotes, code,
// rules, tables, bold, italic, strikethrough, links and pictures, as
// hopper-core's `to_markdown` writes them and as GitHub release notes do.
// Text is escaped as it is written out, and links and pictures must be
// http(s), so text from mod pages can't inject markup.

const esc = (s) => s.replace(/&/g, '&amp;').replace(/</g, '&lt;').replace(/>/g, '&gt;').replace(/"/g, '&quot;');

const PUNCT = /[!-/:-@[-`{-~]/;
const isSpace = (c) => c === undefined || c === '' || /\s/.test(c);
const isPunct = (c) => c !== undefined && c !== '' && (PUNCT.test(c) || (!/[\p{L}\p{N}]/u.test(c) && !/\s/.test(c)));
const safe = (u) => /^https?:\/\/[^\s<>"]+$/i.test(u);
// Spaces in an address (a typo that browsers forgive) are written as %20.
const fix = (u) => u.trim().replace(/\s/g, '%20');

// Raw HTML typed in Markdown (release notes do it): these tags show as what they mean,
// the other HTML tags go and their text stays, and anything else (`<modid>`, `List<T>`) is text.
const CODE_TAGS = new Set(['code', 'tt', 'kbd', 'samp', 'var']);
const STYLE_TAGS = { b: 'b', strong: 'b', i: 'i', em: 'i', s: 's', del: 's', strike: 's' };
const DROPPED_TAGS = new Set(
  'u ins small big mark sub sup span font abbr cite q dfn time data bdi bdo ruby rt rp wbr p div center section article header footer nav aside main details summary figure figcaption blockquote h1 h2 h3 h4 h5 h6 ul ol li menu dl dt dd table thead tbody tfoot tr td th caption colgroup col hr pre label button input select option optgroup textarea form fieldset legend output meter progress'.split(' '),
);
const RAW_TAG = /^<(\/?)([a-zA-Z][a-zA-Z0-9]*)(\s[^<>]*)?\/?>/;

/** `(destination "title")` at the start of `s`: the address and how much it takes, or null. */
function destination(s) {
  if (s[0] !== '(') return null;
  let i = 1;
  while (/\s/.test(s[i] ?? 'x')) i++;
  let url;
  if (s[i] === '<') {
    const end = s.indexOf('>', i);
    if (end < 0 || s.slice(i, end).includes('\n')) return null;
    url = s.slice(i + 1, end);
    i = end + 1;
  } else {
    let depth = 0;
    const from = i;
    for (; i < s.length; i++) {
      const c = s[i];
      if (c === '\\') i++;
      else if (c === '(') depth++;
      else if (c === ')') {
        if (depth === 0) break;
        depth--;
      } else if (/\s/.test(c)) break;
    }
    url = s.slice(from, i);
  }
  while (/\s/.test(s[i] ?? 'x')) i++;
  const q = s[i];
  if (q === '"' || q === "'") {
    const end = s.indexOf(q, i + 1);
    if (end < 0) return null;
    i = end + 1;
    while (/\s/.test(s[i] ?? 'x')) i++;
  }
  return s[i] === ')' ? { url: fix(url).replace(/\\([!-/:-@[-`{-~])/g, '$1'), used: i + 1 } : null;
}

/** The index of the `]` that closes the `[` at `from`, skipping escapes and code. */
function closing(s, from) {
  let depth = 0;
  for (let i = from; i < s.length; i++) {
    const c = s[i];
    if (c === '\\') i++;
    else if (c === '`') {
      const run = /^`+/.exec(s.slice(i))[0];
      const end = s.indexOf(run, i + run.length);
      if (end >= 0) i = end + run.length - 1;
      else i += run.length - 1;
    } else if (c === '[') depth++;
    else if (c === ']' && --depth === 0) return i;
  }
  return -1;
}

/** Inline Markdown as HTML. */
function inline(s) {
  // Pieces are text (already escaped), finished HTML, or a run of emphasis marks.
  const items = [];
  let text = '';
  const flush = () => {
    if (text) items.push({ html: esc(text) });
    text = '';
  };
  let i = 0;
  let tag;
  // Style tags opened and not yet closed, so a stray closing tag adds nothing.
  const shut = {};
  while (i < s.length) {
    const c = s[i];
    if (c === '\\' && i + 1 < s.length && PUNCT.test(s[i + 1])) {
      text += s[i + 1];
      i += 2;
    } else if (c === '`') {
      const run = /^`+/.exec(s.slice(i))[0];
      const end = s.indexOf(run, i + run.length);
      if (end < 0) {
        text += run;
        i += run.length;
      } else {
        flush();
        items.push({ html: `<code>${esc(s.slice(i + run.length, end).trim())}</code>` });
        i = end + run.length;
      }
    } else if ((c === '[' || (c === '!' && s[i + 1] === '['))) {
      const image = c === '!';
      const open = image ? i + 1 : i;
      const close = closing(s, open);
      const dest = close < 0 ? null : destination(s.slice(close + 1));
      if (dest && safe(dest.url)) {
        flush();
        const label = s.slice(open + 1, close);
        if (image) {
          // The width a picture was kept at (`#w=16`) is its size in the line.
          const m = /#w=(\d+)$/.exec(dest.url);
          const src = m ? dest.url.slice(0, m.index) : dest.url;
          const style = m ? ` style="max-width:min(${+m[1]}px,100%)"` : '';
          items.push({ html: `<img src="${esc(src)}" alt="${esc(label.replace(/\\(.)/g, '$1'))}" loading="lazy"${style}>` });
        } else {
          items.push({ html: `<a href="${esc(dest.url)}" target="_blank" rel="noreferrer">${inline(label)}</a>` });
        }
        i = close + 1 + dest.used;
      } else {
        text += c;
        i++;
      }
    } else if (c === '<' && /^<https?:\/\/[^\s<>]+>/i.test(s.slice(i))) {
      flush();
      const url = /^<([^>]+)>/.exec(s.slice(i))[1];
      items.push({ html: `<a href="${esc(url)}" target="_blank" rel="noreferrer">${esc(url)}</a>` });
      i += url.length + 2;
    } else if (c === '<' && /^<br\s*\/?>/i.test(s.slice(i))) {
      flush();
      items.push({ html: '<br>' });
      i += /^<br\s*\/?>/i.exec(s.slice(i))[0].length;
    } else if (c === '<' && (tag = RAW_TAG.exec(s.slice(i))) && (CODE_TAGS.has(tag[2].toLowerCase()) || tag[2].toLowerCase() in STYLE_TAGS || DROPPED_TAGS.has(tag[2].toLowerCase()) || tag[2].toLowerCase() === 'a')) {
      const name = tag[2].toLowerCase();
      const after = s.slice(i + tag[0].length);
      const end = new RegExp(`</${name}\\s*>`, 'i').exec(after);
      flush();
      if (CODE_TAGS.has(name) && !tag[1] && end) {
        items.push({ html: `<code>${esc(after.slice(0, end.index).trim())}</code>` });
        i += tag[0].length + end.index + end[0].length;
        continue;
      }
      if (name in STYLE_TAGS) {
        const t = STYLE_TAGS[name];
        if (!tag[1] && end) {
          shut[t] = (shut[t] ?? 0) + 1;
          items.push({ html: `<${t}>` });
        } else if (tag[1] && shut[t] > 0) {
          shut[t]--;
          items.push({ html: `</${t}>` });
        }
      } else if (name === 'a' && !tag[1] && end) {
        const href = /\shref\s*=\s*(?:"([^"]*)"|'([^']*)')/i.exec(tag[3] ?? '');
        const url = href ? (href[1] ?? href[2]).trim() : '';
        if (safe(url)) {
          items.push({ html: `<a href="${esc(url)}" target="_blank" rel="noreferrer">${inline(after.slice(0, end.index))}</a>` });
          i += tag[0].length + end.index + end[0].length;
          continue;
        }
      }
      i += tag[0].length;
    } else if (c === '*' || c === '_' || (c === '~' && s[i + 1] === '~')) {
      let n = 1;
      while (s[i + n] === c) n++;
      if (c === '~') {
        // `~~` only: a single tilde is text.
        n = n >= 2 ? 2 : 1;
        if (n === 1) {
          text += c;
          i++;
          continue;
        }
      }
      const prev = s[i - 1];
      const next = s[i + n];
      const left = !isSpace(next) && (!isPunct(next) || isSpace(prev) || isPunct(prev));
      const right = !isSpace(prev) && (!isPunct(prev) || isSpace(next) || isPunct(next));
      const open = c === '_' ? left && (!right || isPunct(prev)) : left;
      const shut = c === '_' ? right && (!left || isPunct(next)) : right;
      flush();
      items.push({ mark: c, n, open, shut, left: n });
      i += n;
    } else {
      text += c;
      i++;
    }
  }
  flush();

  // Emphasis: each closing run takes the nearest opening run of its kind.
  for (let k = 0; k < items.length; k++) {
    const it = items[k];
    if (!it.mark || !it.shut || it.dead || it.left === 0) continue;
    let j = k - 1;
    while (it.left > 0 && j >= 0) {
      const o = items[j];
      if (o.mark === it.mark && o.open && !o.dead && o.left > 0 && !((o.shut || it.open) && (o.n + it.n) % 3 === 0 && (o.n % 3 !== 0 || it.n % 3 !== 0))) {
        const use = it.mark === '~' ? 2 : Math.min(o.left, it.left) >= 2 ? 2 : 1;
        const tag = it.mark === '~' ? 's' : use === 2 ? 'b' : 'i';
        // What is between them is inside; marks left unused stay text.
        for (let m = j + 1; m < k; m++) if (items[m].mark) items[m].dead = true;
        o.left -= use;
        it.left -= use;
        o.after = `<${tag}>` + (o.after ?? '');
        it.before = (it.before ?? '') + `</${tag}>`;
        j = k - 1;
        if (o.left === 0) o.open = false;
      } else j--;
    }
  }
  return items
    .map((it) => {
      if (!it.mark) return it.html;
      const rest = it.mark.repeat(it.left);
      // Opening tags go after the unused marks, closing ones before them, so
      // nesting stays right when a run is only partly used.
      return `${it.before ?? ''}${esc(rest)}${it.after ?? ''}`;
    })
    .join('');
}

const cells = (line) =>
  line
    .trim()
    .replace(/^\|/, '')
    .replace(/(?<!\\)\|$/, '')
    .split(/(?<!\\)\|/)
    .map((c) => c.trim().replace(/\\\|/g, '|'));

export function md(text) {
  const out = [];
  // Open lists, by the indent of their items.
  let lists = [];
  const closeLists = (to = 0) => {
    while (lists.length > to) out.push(`</${lists.pop().tag}>`);
  };
  const lines = String(text || '').split(/\r?\n/);
  for (let n = 0; n < lines.length; n++) {
    const line = lines[n].trimEnd();
    const fence = /^\s*(`{3,}|~{3,})/.exec(line);
    if (fence) {
      closeLists();
      const code = [];
      for (n++; n < lines.length && !new RegExp(`^\\s*${fence[1][0]}{${fence[1].length},}\\s*$`).test(lines[n]); n++) code.push(lines[n]);
      out.push(`<pre><code>${esc(code.join('\n'))}</code></pre>`);
      continue;
    }
    if (/^\s*\|/.test(line) && /^\s*\|?\s*:?-{2,}:?\s*(\|\s*:?-{2,}:?\s*)*\|?\s*$/.test(lines[n + 1] ?? '')) {
      closeLists();
      const head = cells(line);
      const rows = [];
      for (n += 2; n < lines.length && /^\s*\|/.test(lines[n]); n++) rows.push(cells(lines[n]));
      n--;
      const row = (cs, tag) => `<tr>${cs.map((c) => `<${tag}>${inline(c)}</${tag}>`).join('')}</tr>`;
      out.push(`<table><thead>${row(head, 'th')}</thead><tbody>${rows.map((r) => row(r, 'td')).join('')}</tbody></table>`);
      continue;
    }
    if (/^\s*\|/.test(line)) {
      // A table row without its header (`to_markdown` joins two tables).
      closeLists();
      const rows = [];
      for (; n < lines.length && /^\s*\|/.test(lines[n]); n++) if (!/^\s*\|?\s*:?-{2,}/.test(lines[n].replace(/\|/g, ''))) rows.push(cells(lines[n]));
      n--;
      out.push(`<table><tbody>${rows.map((r) => `<tr>${r.map((c) => `<td>${inline(c)}</td>`).join('')}</tr>`).join('')}</tbody></table>`);
      continue;
    }
    const h = line.match(/^ {0,3}(#{1,6})(?:[ \t]+(.*?))?(?:[ \t]+#+)?$/);
    const li = line.match(/^(\s*)([-*+]|\d+[.)])[ \t]+(.*)$/);
    if (h) {
      closeLists();
      const lvl = Math.min(h[1].length + 2, 6);
      out.push(`<h${lvl}>${inline((h[2] ?? '').replace(/[ \t]+#+$/, ''))}</h${lvl}>`);
    } else if (/^\s*([-*_])(\s*\1){2,}\s*$/.test(line)) {
      closeLists();
      out.push('<hr>');
    } else if (li) {
      const indent = li[1].replace(/\t/g, '    ').length;
      const tag = /\d/.test(li[2]) ? 'ol' : 'ul';
      while (lists.length && indent < lists[lists.length - 1].indent) out.push(`</${lists.pop().tag}>`);
      const top = lists[lists.length - 1];
      if (!top || indent > top.indent) {
        out.push(`<${tag}>`);
        lists.push({ indent, tag });
      } else if (top.tag !== tag) {
        out.push(`</${lists.pop().tag}><${tag}>`);
        lists.push({ indent, tag });
      }
      out.push(`<li>${inline(li[3])}</li>`);
    } else if (/^\s*>/.test(line)) {
      closeLists();
      const quote = [];
      for (; n < lines.length && /^\s*>/.test(lines[n]); n++) quote.push(lines[n].replace(/^\s*>[ \t]?/, ''));
      n--;
      out.push(`<blockquote>${md(quote.join('\n'))}</blockquote>`);
    } else if (!line.trim()) {
      closeLists();
    } else {
      closeLists();
      out.push(`<p>${inline(line.trim())}</p>`);
    }
  }
  closeLists();
  return out.join('');
}
