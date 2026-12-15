import test from 'node:test';
import assert from 'node:assert/strict';
import { md } from '../src/lib/md.js';

// The Markdown hopper-core's `to_markdown` writes, and what release notes use.

test('bold, italic and strikethrough, nested and side by side', () => {
  assert.equal(md('**a** and *b* and ~~c~~'), '<p><b>a</b> and <i>b</i> and <s>c</s></p>');
  assert.equal(md('*soft **loud***'), '<p><i>soft <b>loud</b></i></p>');
  assert.equal(md('***both***'), '<p><i><b>both</b></i></p>');
  assert.equal(md('**Block API**:A set'), '<p><b>Block API</b>:A set</p>');
  assert.equal(md('**`x`** and _under_'), '<p><b><code>x</code></b> and <i>under</i></p>');
});

test('stars and underscores that are not emphasis stay text', () => {
  assert.equal(md('2 * 3 * 4 and snake_case_name'), '<p>2 * 3 * 4 and snake_case_name</p>');
  assert.equal(md('a lone ** or one * there'), '<p>a lone ** or one * there</p>');
  assert.equal(md('**never closed'), '<p>**never closed</p>');
});

test('backslash escapes show the character', () => {
  assert.equal(md('a \\& b \\&gt; c \\# d \\* e \\_f\\_'), '<p>a &amp; b &amp;gt; c # d * e _f_</p>');
  assert.equal(md('C:\\Users and \\\\'), '<p>C:\\Users and \\</p>');
});

test('links: angle addresses, parentheses, queries, titles', () => {
  const a = (u, t) => `<a href="${u}" target="_blank" rel="noreferrer">${t}</a>`;
  assert.equal(md('[x](<https://a.b/p_(q)?a=1&b=2>) tail'), `<p>${a('https://a.b/p_(q)?a=1&amp;b=2', 'x')} tail</p>`);
  assert.equal(md('[x](https://a.b/p_(q)) tail'), `<p>${a('https://a.b/p_(q)', 'x')} tail</p>`);
  assert.equal(md('[x](https://a.b/ "a title") tail'), `<p>${a('https://a.b/', 'x')} tail</p>`);
  assert.equal(md('[x](<https://a.b/a b>)'), `<p>${a('https://a.b/a%20b', 'x')}</p>`);
  assert.equal(md('see <https://a.b/c>'), `<p>see ${a('https://a.b/c', 'https://a.b/c')}</p>`);
  assert.equal(md('wow\\![go](<https://x.y/>)'), `<p>wow!${a('https://x.y/', 'go')}</p>`);
});

test('pictures keep their link and their small size', () => {
  assert.equal(
    md('[![i](<https://m/i.png#w=16>)](<https://c/g>) hi'),
    '<p><a href="https://c/g" target="_blank" rel="noreferrer"><img src="https://m/i.png" alt="i" loading="lazy" style="max-width:min(16px,100%)"></a> hi</p>',
  );
});

test('only http(s) addresses become links or pictures', () => {
  assert.equal(md('[x](javascript:alert(1))'), '<p>[x](javascript:alert(1))</p>');
  assert.equal(md('![x](data:text/html,hi)'), '<p>![x](data:text/html,hi)</p>');
  assert.equal(md('<script>bad()</script>'), '<p>&lt;script&gt;bad()&lt;/script&gt;</p>');
  assert.equal(md('[<img src=x onerror=1>](https://a.b/)').includes('<img'), false);
});

test('headings, nested lists, rules, quotes, code and tables', () => {
  assert.equal(md('## T ##\n#hashtag'), '<h4>T</h4><p>#hashtag</p>');
  assert.equal(md('- a\n  - b\n- c\n1. one\n2. two'), '<ul><li>a</li><ul><li>b</li></ul><li>c</li></ul><ol><li>one</li><li>two</li></ol>');
  assert.equal(md('a\n\n---\n\nb'), '<p>a</p><hr><p>b</p>');
  assert.equal(md('> quoted *x*'), '<blockquote><p>quoted <i>x</i></p></blockquote>');
  assert.equal(md('```\ncode **x** <b>\n```'), '<pre><code>code **x** &lt;b&gt;</code></pre>');
  assert.equal(
    md('| A | B |\n| --- | --- |\n| 1 | **2** |'),
    '<table><thead><tr><th>A</th><th>B</th></tr></thead><tbody><tr><td>1</td><td><b>2</b></td></tr></tbody></table>',
  );
});

test('empty input is empty', () => {
  assert.equal(md(''), '');
  assert.equal(md(null), '');
});

test('+ is a bullet like - and *, only at the start of a line', () => {
  assert.equal(md('+ one\n+ two\n  + nested'), '<ul><li>one</li><li>two</li><ul><li>nested</li></ul></ul>');
  assert.equal(md('1 + 2 and C++\n+1 point'), '<p>1 + 2 and C++</p><p>+1 point</p>');
});
