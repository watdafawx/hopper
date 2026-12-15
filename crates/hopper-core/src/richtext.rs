//! Renders the HTML CurseForge uses for descriptions and changelogs as
//! formatted text: headings, paragraphs, nested bullets and numbered lists,
//! bold, italics, code and code blocks, links, images, tables, rules and
//! videos (YouTube, Vimeo and Streamable embeds, links to them standing alone
//! in a paragraph, and `.mp4`/`.webm` files). Scripts, styles and other
//! iframes are dropped.

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Span {
    pub text: String,
    pub bold: bool,
    pub italic: bool,
    pub code: bool,
    /// Struck through (`<del>`, `~~text~~`).
    pub strike: bool,
    pub link: Option<String>,
    /// An image's URL; `text` is then its alt text.
    pub image: Option<String>,
    /// The width the page gave the image, in pixels.
    pub width: Option<u32>,
    /// The height the page gave the image, in pixels (badges often set
    /// only this: `<img height="48">`).
    pub height: Option<u32>,
}

impl Span {
    /// The key an image is fetched and cached under: its URL, with the
    /// width to show it at (`url#w=156`) when the page set one.
    pub fn image_key(&self) -> Option<String> {
        Some(crate::imgcache::width_key(self.image.as_ref()?, self.width))
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Kind {
    Para,
    Heading(u8),
    /// List item at a nesting depth (0 = top level).
    Bullet(u8),
    /// Numbered list item at a nesting depth.
    Numbered(u8),
    Rule,
    /// A preformatted block; its text keeps its line breaks.
    Code,
    /// A table row, one span list per cell. `spans` stays empty.
    Row(Vec<Vec<Span>>),
    /// A video. `spans` stays empty.
    Video(Video),
}

/// A video in a description: a YouTube, Vimeo or Streamable one, or a
/// video file.
#[derive(Clone, Debug, PartialEq)]
pub struct Video {
    /// Its page (or the file), for the browser.
    pub url: String,
    /// The player page to embed; `None` for a video file.
    pub embed: Option<String>,
    /// A poster image URL, when one is known.
    pub thumb: Option<String>,
}

impl Video {
    /// The site it plays on, for labels.
    pub fn site(&self) -> &'static str {
        if self.url.contains("youtube.com/") {
            "YouTube"
        } else if self.url.contains("vimeo.com/") {
            "Vimeo"
        } else if self.url.contains("streamable.com/") {
            "Streamable"
        } else {
            "video"
        }
    }
}

/// `u` as a video, when it is one: a YouTube page, short link or embed, a
/// Vimeo or Streamable page or player, or a `.mp4`/`.webm` file.
pub fn video_of(u: &str) -> Option<Video> {
    let u = u.trim();
    let rest = u
        .strip_prefix("https://")
        .or_else(|| u.strip_prefix("http://"))
        .or_else(|| u.strip_prefix("//"))?;
    let (host, path) = rest.split_once('/').unwrap_or((rest, ""));
    let host = host.to_ascii_lowercase();
    let host = host
        .strip_prefix("www.")
        .or_else(|| host.strip_prefix("m."))
        .unwrap_or(&host);
    let id_of = |s: &str| -> Option<String> {
        let id: String = s
            .chars()
            .take_while(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
            .collect();
        (!id.is_empty()).then_some(id)
    };
    let youtube = |id: String| Video {
        url: format!("https://www.youtube.com/watch?v={id}"),
        embed: Some(format!("https://www.youtube.com/embed/{id}")),
        thumb: Some(format!("https://img.youtube.com/vi/{id}/hqdefault.jpg")),
    };
    match host {
        "youtube.com" | "youtube-nocookie.com" | "music.youtube.com" => {
            if let Some(p) = path
                .strip_prefix("embed/")
                .or_else(|| path.strip_prefix("shorts/"))
                .or_else(|| path.strip_prefix("live/"))
                .or_else(|| path.strip_prefix("v/"))
            {
                return id_of(p).map(youtube);
            }
            let query = path.strip_prefix("watch")?.split_once('?')?.1;
            let v = query.split('&').find_map(|kv| kv.strip_prefix("v="))?;
            id_of(v).map(youtube)
        }
        "youtu.be" => id_of(path).map(youtube),
        "vimeo.com" | "player.vimeo.com" => {
            let p = path.strip_prefix("video/").unwrap_or(path);
            let id: String = p.chars().take_while(char::is_ascii_digit).collect();
            if id.is_empty() {
                return None;
            }
            // Unlisted videos carry a hash: vimeo.com/ID/HASH or ?h=HASH.
            let hash = p[id.len()..]
                .strip_prefix('/')
                .and_then(id_of)
                .or_else(|| {
                    let q = p.split_once('?')?.1;
                    q.split('&').find_map(|kv| kv.strip_prefix("h=")).and_then(id_of)
                });
            Some(Video {
                url: match &hash {
                    Some(h) => format!("https://vimeo.com/{id}/{h}"),
                    None => format!("https://vimeo.com/{id}"),
                },
                embed: Some(match &hash {
                    Some(h) => format!("https://player.vimeo.com/video/{id}?h={h}"),
                    None => format!("https://player.vimeo.com/video/{id}"),
                }),
                thumb: None,
            })
        }
        "streamable.com" => {
            let p = path
                .strip_prefix("e/")
                .or_else(|| path.strip_prefix("o/"))
                .unwrap_or(path);
            let id = id_of(p)?;
            Some(Video {
                url: format!("https://streamable.com/{id}"),
                embed: Some(format!("https://streamable.com/e/{id}")),
                thumb: None,
            })
        }
        _ => {
            let file = path.split(['?', '#']).next().unwrap_or("").to_ascii_lowercase();
            (file.ends_with(".mp4") || file.ends_with(".webm")).then(|| Video {
                url: format!("https://{rest}"),
                embed: None,
                thumb: None,
            })
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Block {
    pub kind: Kind,
    pub spans: Vec<Span>,
}

fn spans_empty(spans: &[Span]) -> bool {
    spans.iter().all(|s| s.image.is_none() && s.text.trim().is_empty())
}

impl Block {
    fn is_empty(&self) -> bool {
        match &self.kind {
            Kind::Rule | Kind::Video(_) => false,
            Kind::Row(cells) => cells.iter().all(|c| spans_empty(c)),
            _ => spans_empty(&self.spans),
        }
    }
}

/// The deepest list nesting kept; deeper items sit at this depth.
const MAX_LIST_DEPTH: usize = 6;

#[derive(Default)]
struct Parser {
    blocks: Vec<Block>,
    cur: Option<Block>,
    bold: u32,
    italic: u32,
    code: u32,
    strike: u32,
    /// Inside `<pre>`: text keeps its whitespace and goes into a code block.
    pre: u32,
    link: Option<String>,
    /// Open lists, innermost last: `true` for a numbered one.
    lists: Vec<bool>,
    skip: u32,
    /// Inside `<video>`: its poster, and whether a source was taken yet.
    video: Option<(Option<String>, bool)>,
    /// Open `<span>`s, and the depth of a CurseForge "Embed Removed" one
    /// being read: its text is dropped and its link becomes the video.
    spans: u32,
    embed_removed: Option<u32>,
    /// Open `<div>`s, innermost last: `true` for a decorative side column.
    divs: Vec<bool>,
    /// How many open `<div>`s are side columns: their pictures are dropped.
    side: u32,
}

impl Parser {
    fn flush(&mut self) {
        if let Some(b) = self.cur.take()
            && !b.is_empty()
        {
            self.blocks.push(b);
        }
    }

    fn start(&mut self, kind: Kind) {
        self.flush();
        self.cur = Some(Block {
            kind,
            spans: Vec::new(),
        });
    }

    fn in_row(&self) -> bool {
        matches!(self.cur, Some(Block { kind: Kind::Row(_), .. }))
    }

    /// Where inline content goes now: the current cell, else the current
    /// block (a paragraph is started when there is none).
    fn spans_mut(&mut self) -> &mut Vec<Span> {
        let block = self.cur.get_or_insert_with(|| Block {
            kind: Kind::Para,
            spans: Vec::new(),
        });
        match &mut block.kind {
            Kind::Row(cells) => {
                if cells.is_empty() {
                    cells.push(Vec::new());
                }
                cells.last_mut().unwrap()
            }
            _ => &mut block.spans,
        }
    }

    fn push(&mut self, span: Span) {
        let spans = self.spans_mut();
        // Merge with the previous span when styles match.
        match spans.last_mut() {
            Some(last)
                if span.image.is_none()
                    && last.image.is_none()
                    && last.bold == span.bold
                    && last.italic == span.italic
                    && last.code == span.code
                    && last.strike == span.strike
                    && last.link == span.link =>
            {
                last.text.push_str(&span.text)
            }
            _ => spans.push(span),
        }
    }

    fn text(&mut self, raw: &str) {
        if self.skip > 0 || self.embed_removed.is_some() {
            return;
        }
        let t = decode_entities(raw);
        if self.pre > 0 {
            if !matches!(self.cur, Some(Block { kind: Kind::Code, .. })) {
                self.start(Kind::Code);
            }
            let block = self.cur.as_mut().unwrap();
            match block.spans.last_mut() {
                Some(last) => last.text.push_str(&t),
                None => block.spans.push(Span {
                    text: t,
                    ..Default::default()
                }),
            }
            return;
        }
        // Collapse whitespace like a browser, but keep it inside <code>.
        // GitHub `:sparkles:` shortcodes show as the emoji, as they do on
        // GitHub; code keeps them as written.
        let mut t = if self.code > 0 { t } else { crate::emoji::shortcodes(&collapse_ws(&t)).into_owned() };
        // Whitespace between <tr> and its first <td> is not a cell.
        let row_without_cells =
            matches!(&self.cur, Some(Block { kind: Kind::Row(c), .. }) if c.is_empty());
        if row_without_cells && t.trim().is_empty() {
            return;
        }
        let empty = spans_empty(self.spans_mut());
        if empty {
            t = t.trim_start().to_string();
        }
        if t.is_empty() {
            return;
        }
        let span = Span {
            text: t,
            bold: self.bold > 0,
            italic: self.italic > 0,
            code: self.code > 0,
            strike: self.strike > 0,
            link: self.link.clone(),
            image: None,
            width: None,
            height: None,
        };
        self.push(span);
    }

    fn image(&mut self, url: String, alt: String, width: Option<u32>, height: Option<u32>) {
        if self.skip > 0 || self.embed_removed.is_some() || self.side > 0 {
            return;
        }
        let alt = collapse_ws(&alt).trim().to_string();
        self.push(Span {
            text: if alt.is_empty() { "image".into() } else { alt },
            link: self.link.clone(),
            image: Some(url),
            width,
            height,
            ..Default::default()
        });
    }

    /// A video block, ending the current block.
    fn video(&mut self, v: Video) {
        if self.skip > 0 {
            return;
        }
        self.flush();
        self.blocks.push(Block {
            kind: Kind::Video(v),
            spans: Vec::new(),
        });
    }

    fn tag(&mut self, tag: &str) {
        let closing = tag.starts_with('/');
        let body = tag.trim_start_matches('/');
        let name: String = body
            .chars()
            .take_while(|c| c.is_ascii_alphanumeric())
            .collect::<String>()
            .to_ascii_lowercase();
        match (name.as_str(), closing) {
            ("script" | "style", false) => self.skip += 1,
            ("script" | "style", true) => self.skip = self.skip.saturating_sub(1),
            ("iframe", false) => {
                if let Some(v) = attr(body, "src").as_deref().and_then(video_of) {
                    self.video(v);
                }
                self.skip += 1;
            }
            ("iframe", true) => self.skip = self.skip.saturating_sub(1),
            ("video", false) => {
                let poster = attr(body, "poster").and_then(|s| abs_url(&s));
                let src = attr(body, "src").and_then(|s| abs_url(&s));
                self.video = Some((poster.clone(), src.is_some()));
                if let Some(url) = src {
                    self.video(Video { url, embed: None, thumb: poster });
                }
            }
            ("source", _) => {
                if let Some((poster, false)) = self.video.clone()
                    && let Some(url) = attr(body, "src").and_then(|s| abs_url(&s))
                {
                    self.video = Some((poster.clone(), true));
                    self.video(Video { url, embed: None, thumb: poster });
                }
            }
            ("video", true) => self.video = None,
            ("br", _) => {
                // A line break inside a list item, heading or cell stays in it.
                if self
                    .cur
                    .as_ref()
                    .is_some_and(|b| matches!(b.kind, Kind::Para))
                {
                    self.start(Kind::Para);
                } else {
                    self.text(" ");
                }
            }
            ("div", false) => {
                // Pages lay a frame out as narrow floated columns of border
                // pictures around the text. Flattened, those pile up as a
                // wall of strips, so their pictures are left out.
                let side = attr(body, "style").is_some_and(|st| is_side_column(&st));
                self.divs.push(side);
                if side {
                    self.side += 1;
                }
                if self.in_row() {
                    self.text(" ");
                } else {
                    self.start(Kind::Para);
                }
            }
            ("div", true) => {
                if self.divs.pop() == Some(true) {
                    self.side = self.side.saturating_sub(1);
                }
                if !self.in_row() {
                    self.flush();
                }
            }
            ("p" | "blockquote" | "center", false) => {
                if self.in_row() {
                    self.text(" ");
                } else {
                    // CurseForge spoilers (`<div class="spoiler">`) show their body inline.
                    self.start(Kind::Para);
                }
            }
            ("p" | "blockquote" | "center", true) => {
                if !self.in_row() {
                    self.flush();
                }
            }
            ("li", true) => self.flush(),
            ("h1" | "h2" | "h3" | "h4" | "h5" | "h6", false) => {
                let level = name[1..].parse().unwrap_or(3);
                self.start(Kind::Heading(level));
            }
            ("h1" | "h2" | "h3" | "h4" | "h5" | "h6", true) => self.flush(),
            ("summary", false) => {
                self.start(Kind::Para);
                self.bold += 1;
            }
            ("summary", true) => {
                self.bold = self.bold.saturating_sub(1);
                self.flush();
            }
            ("ul" | "ol" | "menu", false) => {
                self.flush();
                self.lists.push(name == "ol");
            }
            ("ul" | "ol" | "menu", true) => {
                self.flush();
                self.lists.pop();
            }
            ("li", false) => {
                // Deeper than this reads the same, and the Markdown view
                // recurses once per level.
                let depth = self.lists.len().saturating_sub(1).min(MAX_LIST_DEPTH) as u8;
                self.start(if self.lists.last() == Some(&true) {
                    Kind::Numbered(depth)
                } else {
                    Kind::Bullet(depth)
                });
            }
            ("table" | "thead" | "tbody" | "tfoot", _) => self.flush(),
            ("tr", false) => self.start(Kind::Row(Vec::new())),
            ("tr", true) => self.flush(),
            ("td" | "th", false) => {
                if !self.in_row() {
                    self.start(Kind::Row(Vec::new()));
                }
                if let Some(Block {
                    kind: Kind::Row(cells),
                    ..
                }) = &mut self.cur
                {
                    cells.push(Vec::new());
                }
            }
            ("hr", _) => {
                self.flush();
                self.blocks.push(Block {
                    kind: Kind::Rule,
                    spans: Vec::new(),
                });
            }
            ("img", _) => {
                if let Some(src) = attr(body, "src").and_then(|s| abs_url(&s)) {
                    let alt = attr(body, "alt").unwrap_or_default();
                    let style = attr(body, "style").unwrap_or_default();
                    let width = attr(body, "width").and_then(|w| px_size(&w)).or_else(|| style_px(&style, "width"));
                    let height = attr(body, "height").and_then(|h| px_size(&h)).or_else(|| style_px(&style, "height"));
                    self.image(src, alt, width, height);
                }
            }
            ("strong" | "b", false) => self.bold += 1,
            ("strong" | "b", true) => self.bold = self.bold.saturating_sub(1),
            ("em" | "i", false) => self.italic += 1,
            ("em" | "i", true) => self.italic = self.italic.saturating_sub(1),
            ("code" | "kbd" | "tt" | "samp" | "var", false) => self.code += 1,
            ("code" | "kbd" | "tt" | "samp" | "var", true) => self.code = self.code.saturating_sub(1),
            ("s" | "del" | "strike", false) => self.strike += 1,
            ("s" | "del" | "strike", true) => self.strike = self.strike.saturating_sub(1),
            ("pre", false) => {
                self.flush();
                self.pre += 1;
            }
            ("pre", true) => {
                self.pre = self.pre.saturating_sub(1);
                self.flush();
            }
            ("span", true) => {
                if self.embed_removed == Some(self.spans) {
                    self.embed_removed = None;
                }
                self.spans = self.spans.saturating_sub(1);
            }
            ("span", false) if attr(body, "class").is_some_and(|c| c.split_whitespace().any(|c| c == "embed-removed")) => {
                // CurseForge swaps an embedded video for "Embed Removed:
                // <link>"; the link is the video.
                self.spans += 1;
                self.embed_removed = Some(self.spans);
            }
            ("span", false) => {
                self.spans += 1;
                // Big text at the start of a paragraph is a heading in
                // disguise (Create's description, among others).
                let px = attr(body, "style").and_then(|s| font_px(&s));
                let fresh = match &self.cur {
                    None => true,
                    Some(b) => matches!(b.kind, Kind::Para) && spans_empty(&b.spans),
                };
                if let Some(px) = px
                    && px >= 18
                    && fresh
                    && !self.in_row()
                {
                    self.start(Kind::Heading(if px >= 24 { 2 } else { 3 }));
                }
            }
            ("a", false) => {
                self.link = attr(body, "href").and_then(|h| abs_url(&h));
                if self.embed_removed.is_some()
                    && let Some(v) = self.link.as_deref().and_then(video_of)
                {
                    let depth = self.embed_removed.take();
                    self.video(v);
                    self.embed_removed = depth;
                }
            }
            ("a", true) => self.link = None,
            _ => {}
        }
    }
}

/// A floated column no wider than an eighth of the page: the border strips
/// of a framed description (`float:left;width:7%`), not content.
fn is_side_column(style: &str) -> bool {
    let lower = style.to_ascii_lowercase().replace(' ', "");
    if !(lower.contains("float:left") || lower.contains("float:right")) {
        return false;
    }
    lower
        .split(';')
        .find_map(|d| d.strip_prefix("width:"))
        .and_then(|w| w.strip_suffix('%'))
        .and_then(|w| w.parse::<f32>().ok())
        .is_some_and(|w| w > 0. && w <= 12.)
}

/// `font-size: 20px` in a style attribute, in pixels (pt scaled).
fn font_px(style: &str) -> Option<u32> {
    let lower = style.to_ascii_lowercase();
    let i = lower.find("font-size")? + "font-size".len();
    let v = lower[i..].trim_start().strip_prefix(':')?.trim_start();
    let digits: String = v.chars().take_while(|c| c.is_ascii_digit() || *c == '.').collect();
    let n: f32 = digits.parse().ok()?;
    let unit = v[digits.len()..].trim_start();
    Some(if unit.starts_with("pt") {
        (n * 4. / 3.) as u32
    } else if unit.starts_with("em") || unit.starts_with("rem") {
        (n * 16.) as u32
    } else {
        n as u32
    })
}

/// A size attribute as whole pixels: "48", "48px", "150.775" and the
/// "750/" a self-closing tag leaves behind all read; percentages don't.
fn px_size(v: &str) -> Option<u32> {
    let v = v.trim();
    let num: String = v.chars().take_while(|c| c.is_ascii_digit() || *c == '.').collect();
    let rest = v[num.len()..].trim_start();
    if rest.starts_with('%') || rest.starts_with("em") || rest.starts_with("rem") || rest.starts_with("vw") {
        return None;
    }
    let n: f32 = num.parse().ok()?;
    // Nothing is shown wider than a screen; "width=9999999999" would
    // overflow the sizes worked out from it.
    (n >= 1.).then(|| (n.round() as u32).min(MAX_IMAGE_PX))
}

/// The largest image size a page may give, in pixels.
const MAX_IMAGE_PX: u32 = 8192;

/// `width: 120px` (or another property) in a style attribute, in pixels.
fn style_px(style: &str, prop: &str) -> Option<u32> {
    style.split(';').find_map(|d| {
        let (k, v) = d.split_once(':')?;
        (k.trim().eq_ignore_ascii_case(prop)).then(|| px_size(v))?
    })
}

/// Tags an author's HTML may hold that CurseForge's Markdown editor shows
/// escaped (`&lt;center&gt;`), read back as tags. Code keeps its text.
const ESCAPED_TAGS: [&str; 44] = [
    "center", "p", "div", "img", "a", "br", "details", "summary", "table", "thead", "tbody", "tr", "td", "th", "h1",
    "h2", "h3", "h4", "h5", "h6", "ul", "ol", "li", "b", "strong", "i", "em", "span", "hr", "u", "menu", "code", "tt",
    "kbd", "samp", "var", "small", "mark", "sub", "sup", "ins", "del", "s", "strike",
];

/// More HTML elements, read back from their escaped form only when they carry
/// an attribute (`&lt;input id="x"&gt;`; their closing tags always): a pasted page's markup, which nobody
/// types as a placeholder the way they do `<time>` or `<label>` in a command.
const ATTRIBUTED_TAGS: [&str; 28] = [
    "input", "label", "textarea", "select", "option", "button", "form", "main", "section", "article", "header",
    "footer", "nav", "aside", "figure", "figcaption", "font", "abbr", "cite", "q", "dfn", "time", "data", "output",
    "fieldset", "legend", "blockquote", "dl",
];

/// `html` with escaped tags of [`ESCAPED_TAGS`] turned back into tags (not
/// inside `<pre>` or `<code>`), and Markdown links CurseForge left as text
/// around its own link (`[Name](<a href=u>u</a>)`) made the link.
fn unescape_tags(html: &str) -> std::borrow::Cow<'_, str> {
    match unescape_tags_once(html) {
        // A picture in a link (`[![alt](img)](url)`): the picture was read first,
        // the link around it needs a second look.
        std::borrow::Cow::Owned(first) if first.contains("](<a ") => std::borrow::Cow::Owned(unescape_tags_once(&first).into_owned()),
        other => other,
    }
}

fn unescape_tags_once(html: &str) -> std::borrow::Cow<'_, str> {
    if !html.contains("&lt;") && !html.contains("](<a ") {
        return std::borrow::Cow::Borrowed(html);
    }
    let lower = html.to_ascii_lowercase();
    let mut out = String::with_capacity(html.len());
    let mut code = 0u32;
    let mut i = 0;
    while i < html.len() {
        let rest = &html[i..];
        let lrest = &lower[i..];
        if rest.starts_with('<') {
            let end = rest.find('>').map_or(rest.len(), |e| e + 1);
            let tag = &lrest[..end];
            if tag.starts_with("<pre") || tag.starts_with("<code") {
                code += 1;
            } else if tag.starts_with("</pre") || tag.starts_with("</code") {
                code = code.saturating_sub(1);
            }
            out.push_str(&rest[..end]);
            i += end;
            continue;
        }
        if code == 0
            && let Some(after) = lrest.strip_prefix("&lt;")
        {
            let name_start = usize::from(after.starts_with('/'));
            let name: String = after[name_start..].chars().take_while(|c| c.is_ascii_alphanumeric()).collect();
            let next = after[name_start + name.len()..].chars().next();
            // The tag ends at the next "&gt;", before any other tag starts.
            // Only that near is looked at: searching the whole rest for
            // every "&lt;" took quadratic time.
            let near = &after.as_bytes()[..after.len().min(604)];
            let close = near
                .windows(4)
                .position(|w| w == b"&gt;")
                .filter(|&c| c < 600 && !after[..c].contains('<') && !after[..c].contains("&lt;"));
            if matches!(next, Some(' ' | '/' | '&' | '\n'))
                && let Some(c) = close
                && (ESCAPED_TAGS.contains(&name.as_str())
                    || ATTRIBUTED_TAGS.contains(&name.as_str()) && (name_start == 1 || has_attribute(&after[..c])))
            {
                out.push('<');
                out.push_str(&decode_entities(&rest[4..4 + c]));
                out.push('>');
                i += 4 + c + 4;
                continue;
            }
        }
        if code == 0
            && let Some((link, used)) = garbled_link(rest).or_else(|| garbled_open_a(rest))
        {
            out.push_str(&link);
            i += used;
            continue;
        }
        if code == 0
            && rest.starts_with('[')
            && let Some(mid) = rest.find("](<a ")
            && mid < 300
            && label_ok(&rest[1..mid])
            && let Some(tag_end) = rest[mid..].find('>')
            && let Some(close) = rest[mid..].find("</a>")
            && tag_end < close
        {
            let tag = &rest[mid + 3..mid + tag_end];
            // The `)` that closes the link, or (the autolinker took it into
            // the address) the one the address ends with.
            let paren = rest[mid + close + 4..].starts_with(')');
            if let Some(href) = attr(tag, "href").filter(|h| paren || h.ends_with(')')) {
                let href = if paren { href.as_str() } else { trim_url_parens(&href) };
                // `![alt](address)` is a picture, not a link with a `!` before it.
                if out.ends_with('!') {
                    out.pop();
                    // Bold around a picture says nothing: `**![](url)**`.
                    if out.ends_with("**") && rest[mid + close + 4 + usize::from(paren)..].starts_with("**") {
                        out.truncate(out.len() - 2);
                        i += 2;
                    }
                    out.push_str(&format!("<img src=\"{}\" alt=\"{}\">", href.replace('"', "&quot;"), rest[1..mid].replace('"', "&quot;")));
                } else {
                    out.push_str(&format!("<a href=\"{}\">{}</a>", href.replace('"', "&quot;"), &rest[1..mid]));
                }
                i += mid + close + 4 + usize::from(paren);
                continue;
            }
        }
        let c = rest.chars().next().unwrap();
        out.push(c);
        i += c.len_utf8();
    }
    std::borrow::Cow::Owned(out)
}

/// Whether `label` is the text of a Markdown link: no brackets or tags in it,
/// except pictures (`[![alt](img)](url)`, read first).
fn label_ok(label: &str) -> bool {
    let mut rest = label;
    while let Some(i) = rest.find("<img ") {
        let Some(end) = rest[i..].find('>') else { return false };
        if rest[..i].contains(['[', ']', '<', '>']) {
            return false;
        }
        rest = &rest[i + end + 1..];
    }
    !rest.contains(['[', ']', '<', '>'])
}

/// An escaped `<a href="url">` whose address CurseForge's autolinker made a link
/// of: `&lt;a href="<a href="url" ...>url</a>"&gt;`. The `<a>` it should be, and
/// the bytes of `rest` it took.
fn garbled_open_a(rest: &str) -> Option<(String, usize)> {
    const HEAD: &str = "&lt;a href=\"<a ";
    if !rest.get(..HEAD.len())?.eq_ignore_ascii_case(HEAD) {
        return None;
    }
    let inner_end = rest.find('>').filter(|&e| e < 600)?;
    let href = attr(&rest[HEAD.len() - 2..inner_end], "href")?;
    let close = inner_end + rest[inner_end..].find("</a>")?;
    let used = close + "</a>\"&gt;".len();
    rest.get(close + 4..used)?.eq_ignore_ascii_case("\"&gt;").then(|| (format!("<a href=\"{}\">", href.replace('"', "&quot;")), used))
}

/// A Markdown link CurseForge's autolinker mangled, as an `<a>` and the bytes of
/// `rest` it took: `\[Label\]([https://a.b/c](<a href="https://a.b/c)" ...>https://a.b/c)</a>)`
/// (the brackets may be escaped). The address is the one in the brackets, less
/// the closing parentheses it was followed by; without this the whole
/// paragraph after it was swallowed into one link.
fn garbled_link(rest: &str) -> Option<(String, usize)> {
    let start = if rest.starts_with("\\[") { 2 } else { usize::from(rest.starts_with('[')) };
    if start == 0 {
        return None;
    }
    let body = &rest[start..];
    // Only the near text is searched, so a page full of `[` stays linear.
    let near = &body.as_bytes()[..body.len().min(300)];
    let mid = near.windows(7).position(|w| w == b"]([http")?;
    let label = body[..mid].trim_end_matches('\\');
    if label.is_empty() || label.contains(['[', ']', '<', '>']) {
        return None;
    }
    let url_at = mid + 3;
    let gap = body.get(url_at..)?.find("](<a ").filter(|&g| g < 600)?;
    let url = &body[url_at..url_at + gap];
    if url.contains(char::is_whitespace) || url.contains(['<', '>', '"']) {
        return None;
    }
    let tag_at = url_at + gap + 2;
    let tag_end = body[tag_at..].find('>')? + tag_at;
    let close = body[tag_end..].find("</a>")? + tag_end;
    let url = trim_url_parens(url);
    let used = start + close + 4 + usize::from(body[close + 4..].starts_with(')'));
    Some((format!("<a href=\"{}\">{}</a>", url, label), used))
}

/// `url` without the closing parentheses (and backslashes) it ends with that
/// no opening one in it matches: they belong to the sentence around the link.
fn trim_url_parens(mut url: &str) -> &str {
    loop {
        let t = url.trim_end_matches('\\');
        match t.strip_suffix(')') {
            Some(u) if t.matches(')').count() > t.matches('(').count() => url = u,
            _ => return t,
        }
    }
}

/// Whether the text of an escaped tag (`input id=&quot;x&quot;`) has an attribute with a quoted value.
fn has_attribute(escaped: &str) -> bool {
    let t = decode_entities(escaped);
    t.contains("=\"") || t.contains("='")
}

/// An href or src as an absolute URL: CurseForge's `/linkout?remoteUrl=`
/// redirects unwrapped, site-relative paths completed, anchors and
/// javascript dropped.
fn abs_url(h: &str) -> Option<String> {
    let h = h.trim();
    // Any CurseForge host's linkout (www., elerium.) wraps the real one.
    let linkout = || {
        let rest = h.strip_prefix("https://")?;
        let (host, path) = rest.split_once('/')?;
        (host == "curseforge.com" || host.ends_with(".curseforge.com")).then_some(())?;
        path.strip_prefix("linkout?remoteUrl=")
    };
    if let Some(enc) = h.strip_prefix("/linkout?remoteUrl=").or_else(linkout) {
        let once = percent_decode(enc);
        let twice = percent_decode(&once);
        return Some(twice).filter(|u| u.starts_with("http"));
    }
    if h.starts_with("http://") || h.starts_with("https://") {
        return Some(h.to_string());
    }
    if let Some(rest) = h.strip_prefix("//") {
        return Some(format!("https://{rest}"));
    }
    if h.starts_with('/') && !h.starts_with("//") {
        return Some(format!("https://www.curseforge.com{h}"));
    }
    None
}

fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%'
            && let Some(hex) = s.get(i + 1..i + 3)
            && let Ok(v) = u8::from_str_radix(hex, 16)
        {
            out.push(v);
            i += 3;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn collapse_ws(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut space = false;
    for c in s.chars() {
        if c.is_whitespace() {
            if !space {
                out.push(' ');
            }
            space = true;
        } else {
            out.push(c);
            space = false;
        }
    }
    out
}

fn attr(tag: &str, name: &str) -> Option<String> {
    let lower = tag.to_ascii_lowercase();
    // Whole attribute names only: `src=` must not match `data-src=`.
    let mut from = 0;
    let i = loop {
        let i = lower[from..].find(&format!("{name}="))? + from;
        let before = lower[..i].chars().next_back();
        if before.is_none_or(|c| c.is_whitespace()) {
            break i + name.len() + 1;
        }
        from = i + name.len();
    };
    let rest = &tag[i..];
    let (q, rest) = match rest.chars().next()? {
        c @ ('"' | '\'') => (c, &rest[1..]),
        _ => (' ', rest),
    };
    Some(decode_entities(&rest[..rest.find(q).unwrap_or(rest.len())]))
}

pub fn parse(html: &str) -> Vec<Block> {
    let mut p = Parser::default();
    let html = unescape_tags(html);
    let mut rest = html.as_ref();
    while !rest.is_empty() {
        match rest.find('<') {
            // A `<` that opens no tag ("a < b", "<3") is text, as in a
            // browser. It used to start a tag running to the end, and a
            // lone `<` at the very end crashed.
            Some(0) if !rest[1..].starts_with(|c: char| c.is_ascii_alphabetic() || matches!(c, '/' | '!' | '?')) => {
                p.text("&lt;");
                rest = &rest[1..];
            }
            // A comment may hold `>`: it ends at `-->`.
            Some(0) if rest.starts_with("<!--") => {
                rest = rest[4..].find("-->").map_or("", |e| &rest[4 + e + 3..]);
            }
            Some(0) => {
                let end = rest.find('>').unwrap_or(rest.len());
                let tag = &rest[1..end];
                if !tag.starts_with(['!', '?']) {
                    p.tag(tag.trim_end_matches('/').trim());
                }
                rest = rest.get(end + 1..).unwrap_or("");
            }
            Some(i) => {
                p.text(&rest[..i]);
                rest = &rest[i..];
            }
            None => {
                p.text(rest);
                rest = "";
            }
        }
    }
    p.flush();
    // Rules at the very start or end only add noise.
    while p.blocks.last().is_some_and(|b| b.kind == Kind::Rule) {
        p.blocks.pop();
    }
    while p.blocks.first().is_some_and(|b| b.kind == Kind::Rule) {
        p.blocks.remove(0);
    }
    p.blocks = p.blocks.into_iter().flat_map(split_images).collect();
    // A paragraph holding only a link to a video (a URL, a titled link or a
    // linked image) is that video.
    for b in &mut p.blocks {
        if let Some(v) = lone_video(b) {
            *b = Block {
                kind: Kind::Video(v),
                spans: Vec::new(),
            };
        }
    }
    // Plain-text changelogs: turn "- item" / "* item" lines into bullets.
    for b in &mut p.blocks {
        if b.kind == Kind::Para
            && let Some(first) = b.spans.first_mut()
            && first.image.is_none()
        {
            for prefix in ["- ", "* ", "+ ", "• "] {
                if let Some(t) = first.text.trim_start().strip_prefix(prefix) {
                    first.text = t.to_string();
                    b.kind = Kind::Bullet(0);
                    break;
                }
            }
        }
    }
    p.blocks
}

/// The widest image that stays in the line of text around it: an icon.
const INLINE_IMAGE_MAX: u32 = 48;

/// A paragraph or heading mixing text and images, split so each run of
/// images is a paragraph of its own. A browser wraps a big image onto its
/// own line ("Ibel<img>A lady who…" in Blackey's Boss Battle); in a line of
/// text the image would shrink to the text's height. Images the page gave
/// a small width stay inline.
fn split_images(b: Block) -> Vec<Block> {
    if !matches!(b.kind, Kind::Para | Kind::Heading(_)) {
        return vec![b];
    }
    let big = |s: &Span| {
        s.image.is_some() && s.width.or(s.height).is_none_or(|w| w > INLINE_IMAGE_MAX)
    };
    let has_text = b.spans.iter().any(|s| s.image.is_none() && !s.text.trim().is_empty());
    if !has_text || !b.spans.iter().any(big) {
        return vec![b];
    }
    let mut out: Vec<Block> = Vec::new();
    // Whitespace between two images stays with them.
    let mut cur: Option<(bool, Vec<Span>)> = None;
    let push = |out: &mut Vec<Block>, (images, spans): (bool, Vec<Span>)| {
        let kind = if images { Kind::Para } else { b.kind.clone() };
        let mut block = Block { kind, spans };
        if !images {
            // Text loses the space that sat against the image.
            if let Some(f) = block.spans.first_mut() {
                f.text = f.text.trim_start().to_string();
            }
            if let Some(l) = block.spans.last_mut() {
                l.text = l.text.trim_end().to_string();
            }
        }
        if !block.is_empty() {
            out.push(block);
        }
    };
    for s in b.spans.iter().cloned() {
        let images = if big(&s) {
            true
        } else if s.image.is_none() && s.text.trim().is_empty() {
            cur.as_ref().is_some_and(|c| c.0)
        } else {
            false
        };
        match &mut cur {
            Some((kind, spans)) if *kind == images => spans.push(s),
            _ => {
                if let Some(c) = cur.take() {
                    push(&mut out, c);
                }
                cur = Some((images, vec![s]));
            }
        }
    }
    if let Some(c) = cur {
        push(&mut out, c);
    }
    out
}

/// The video a paragraph of nothing but one link to it stands for. A linked
/// image becomes the poster of a video that has none.
fn lone_video(b: &Block) -> Option<Video> {
    if b.kind != Kind::Para {
        return None;
    }
    let mut spans = b
        .spans
        .iter()
        .filter(|s| s.image.is_some() || !s.text.trim().is_empty());
    let s = spans.next()?;
    if spans.next().is_some() {
        return None;
    }
    let target = match &s.link {
        Some(l) => l.clone(),
        None if s.image.is_none() => match bare_urls(s.text.trim()).as_slice() {
            [(u, true)] => u.to_string(),
            _ => return None,
        },
        None => return None,
    };
    let mut v = video_of(&target)?;
    if v.thumb.is_none() {
        v.thumb = s.image.clone();
    }
    Some(v)
}

/// Every image key ([`Span::image_key`]) in `blocks`, in order, each once.
pub fn images(blocks: &[Block]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut add = |spans: &[Span]| {
        for s in spans {
            if let Some(k) = s.image_key()
                && !out.contains(&k)
            {
                out.push(k);
            }
        }
    };
    for b in blocks {
        match &b.kind {
            Kind::Row(cells) => cells.iter().for_each(|c| add(c)),
            Kind::Video(Video { thumb: Some(t), .. }) => add(&[Span {
                image: Some(t.clone()),
                ..Default::default()
            }]),
            _ => add(&b.spans),
        }
    }
    out
}

/// A CurseForge changelog. It is HTML, but many authors type Markdown into
/// the box, which CurseForge wraps in paragraphs untouched: `# Changelog`,
/// `**bold**`, `` `code` `` and `- item` would show as typed. When the text
/// reads as Markdown, it is parsed as Markdown.
///
/// Two more shapes of the same thing are read too: the whole text inside
/// `<pre>` / `<code>` (it would show monospace), and Markdown whose line
/// breaks were lost on the way (see [`restore_breaks`]).
pub fn parse_changelog(html: &str) -> Vec<Block> {
    // Escaped tags and mangled links are put right once, for every way it is read below.
    let html = unescape_tags(html);
    let html = unescape_twice(&html);
    let html = html.as_ref();
    let blocks = parse(html);
    if let Some(text) = all_code_text(&blocks)
        && has_markdown(&text)
    {
        return parse_markdown(&restore_breaks(&text));
    }
    if looks_like_markdown(&blocks) {
        return parse_markdown(&restore_breaks(&html_to_lines(html)));
    }
    // Real HTML with a little Markdown typed among it.
    match typed_markdown_in_html(html) {
        std::borrow::Cow::Borrowed(_) => blocks,
        std::borrow::Cow::Owned(fixed) => parse(&fixed),
    }
}

/// A CurseForge project description. It is HTML, but some authors type
/// Markdown into the box (`<p># Title</p>`, `<p>**bold**</p>`, a list as
/// `- a<br>- b`), which would show as typed. A page that is only paragraphs
/// and line breaks and reads as Markdown (see [`typed_markdown`]) is parsed
/// as Markdown. A page with real headings, lists, tables, code or videos is
/// read as HTML, but the Markdown typed among it is still read (see
/// [`typed_markdown_in_html`]).
pub fn parse_description(html: &str) -> Vec<Block> {
    let html = unescape_tags(html);
    let html = unescape_twice(&html);
    let html = html.as_ref();
    let blocks = parse(html);
    if typed_markdown(&blocks, html) {
        return parse_markdown(&restore_breaks(&html_to_lines(html)));
    }
    // A page of real HTML with a few typed Markdown lines among it.
    match typed_markdown_in_html(html) {
        std::borrow::Cow::Borrowed(_) => blocks,
        std::borrow::Cow::Owned(fixed) => parse(&fixed),
    }
}

/// Whether a description's `blocks` (parsed from `html`) are Markdown typed
/// into the editor: nothing but paragraphs, no list, table or code markup,
/// and either two `# Heading` paragraphs, or one and `**bold**` /
/// `` `code` `` in two blocks. Stricter than [`looks_like_markdown`]: a
/// `# comment` line in a config snippet or a lone `**` must not turn a page
/// into Markdown.
fn typed_markdown(blocks: &[Block], html: &str) -> bool {
    if !blocks.iter().all(|b| matches!(b.kind, Kind::Para | Kind::Bullet(_) | Kind::Numbered(_))) {
        return false;
    }
    // `- a<br>- b` already reads as a list; a real `<ul>` is the editor's.
    let lower = html.to_ascii_lowercase();
    if ["<ul", "<ol", "<li", "<table", "<pre", "<h1", "<h2", "<h3", "<h4", "<h5", "<h6", "<iframe"].iter().any(|t| lower.contains(t)) {
        return false;
    }
    let marked = blocks
        .iter()
        .filter(|b| {
            let t: String = b.spans.iter().filter(|s| s.image.is_none() && !s.code).map(|s| s.text.as_str()).collect();
            t.matches("**").count() >= 2 || t.matches('`').count() >= 2
        })
        .count();
    let heads = heading_paragraphs(&lower);
    heads >= 2 || heads == 1 && marked >= 2
}

/// How many `<p>` in `html` (lower case) are one `# Heading` line and
/// nothing else: a `<br>` in it means a pasted snippet, not a typed title.
fn heading_paragraphs(html: &str) -> usize {
    let mut n = 0;
    let mut rest = html;
    while let Some(i) = rest.find("<p") {
        rest = &rest[i + 2..];
        if !rest.starts_with(['>', ' ']) {
            continue;
        }
        let Some(open) = rest.find('>') else { break };
        let inner = &rest[open + 1..];
        let inner = &inner[..inner.find("</p>").unwrap_or(inner.len())];
        if is_heading_start(inner) && !inner.contains("<br") {
            n += 1;
        }
    }
    n
}

/// One piece of an HTML page: a run of text, or a tag.
enum Tok<'a> {
    Text(&'a str),
    Tag { raw: &'a str, name: String, closing: bool },
}

/// Where a tag starts in `s`: a `<` followed by a letter, `/`, `!` or `?`.
/// Any other `<` ("a < b", "<3") is text.
fn next_tag(s: &str) -> Option<usize> {
    s.match_indices('<')
        .map(|(i, _)| i)
        .find(|&i| s[i + 1..].starts_with(|c: char| c.is_ascii_alphabetic() || matches!(c, '/' | '!' | '?')))
}

fn tokens(html: &str) -> Vec<Tok<'_>> {
    let mut out = Vec::new();
    let mut rest = html;
    while !rest.is_empty() {
        match next_tag(rest) {
            None => {
                out.push(Tok::Text(rest));
                break;
            }
            Some(i) if i > 0 => {
                out.push(Tok::Text(&rest[..i]));
                rest = &rest[i..];
            }
            Some(_) => {
                let end = if rest.starts_with("<!--") {
                    rest.find("-->").map_or(rest.len(), |e| e + 3)
                } else {
                    rest.find('>').map_or(rest.len(), |e| e + 1)
                };
                let raw = &rest[..end];
                let name: String = raw
                    .trim_start_matches('<')
                    .trim_start_matches('/')
                    .chars()
                    .take_while(|c| c.is_ascii_alphanumeric())
                    .collect();
                out.push(Tok::Tag { raw, name: name.to_ascii_lowercase(), closing: raw.starts_with("</") });
                rest = &rest[end..];
            }
        }
    }
    out
}

/// A text node as plain text, its `&nbsp;` kept as non-breaking spaces (a page
/// indents with them).
fn text_of(s: &str) -> String {
    decode_entities(&s.replace("&nbsp;", "\u{a0}"))
}

/// Text as it goes back into HTML.
fn esc(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

/// Tags whose text is literal: `#` and `**` in code, tables and embeds are
/// what the author meant, and the text of a link is the link.
const LITERAL_TAGS: [&str; 19] = [
    "pre", "code", "kbd", "samp", "tt", "var", "script", "style", "iframe", "textarea", "table", "a", "button", "select", "svg", "math",
    "noscript", "title", "head",
];

/// Of those, the ones that hold whole blocks, which are left alone entirely.
const WALLED_TAGS: [&str; 7] = ["pre", "table", "script", "style", "iframe", "textarea", "head"];

/// Tags that start or end a block of text; `<br>` breaks a line inside one.
const BLOCK_TAGS: [&str; 33] = [
    "p", "div", "h1", "h2", "h3", "h4", "h5", "h6", "li", "ul", "ol", "blockquote", "center", "hr", "details", "summary",
    "table", "thead", "tbody", "tfoot", "tr", "td", "th", "pre", "iframe", "video", "section", "article", "header",
    "footer", "dl", "dt", "dd",
];

/// `text` (plain, entities decoded) with the Markdown typed into it made
/// HTML, or `None` when it holds none. Only whole pairs count (`**a**`,
/// `*a*`, `_a_`, `` `a` ``, `~~a~~`, `[a](https://b)`, `![a](https://b)`); a
/// `*` or `_` inside a word (`2*3*4`, `snake_case`) or an address, and a
/// backslash (a Windows path), are plain text.
fn typed_inline(text: &str) -> Option<String> {
    if !text.contains(['*', '_', '`', '~', '[']) {
        return None;
    }
    // Private characters stand in for what must not be read as Markdown.
    const SLASH: char = '\u{E000}';
    const STAR: char = '\u{E001}';
    const UNDER: char = '\u{E002}';
    let chars: Vec<char> = text.chars().collect();
    let mut guarded = String::with_capacity(text.len());
    let mut in_address = false;
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if c.is_whitespace() {
            in_address = false;
        }
        if c == ':' && chars[i..].starts_with(&[':', '/', '/']) {
            in_address = true;
        }
        if matches!(c, '*' | '_') {
            let mut j = i;
            while j < chars.len() && chars[j] == c {
                j += 1;
            }
            let in_word = i > 0 && chars[i - 1].is_alphanumeric() && chars.get(j).is_some_and(|n| n.is_alphanumeric());
            let mark = if in_word || in_address { if c == '*' { STAR } else { UNDER } } else { c };
            guarded.extend(std::iter::repeat_n(mark, j - i));
            i = j;
            continue;
        }
        guarded.push(if c == '\\' { SLASH } else { c });
        i += 1;
    }
    // Whole pairs only: `**a ** b` or a lone `_x` would run to the end.
    let (html, open) = inline_md_run(&esc(&guarded), &Refs::new(), 0);
    let made = ["<strong>", "<em>", "<code>", "<del>", "<a href=", "<img "].iter().any(|t| html.contains(t));
    // `*.*` and `**` around nothing are marks of the text, not emphasis.
    let empty_pair = ["strong", "em", "del"].iter().any(|t| {
        html.match_indices(&format!("<{t}>")).any(|(i, m)| {
            let inner = &html[i + m.len()..];
            !inner[..inner.find(&format!("</{t}>")).unwrap_or(inner.len())].chars().any(char::is_alphanumeric)
        })
    });
    // A link or a picture needs an address.
    let addresses_ok = html.match_indices("href=\"").chain(html.match_indices("src=\"")).all(|(i, m)| {
        let url = &html[i + m.len()..];
        ["http://", "https://", "mailto:", "#", "/"].iter().any(|p| url.starts_with(p))
    });
    (made && !open && !empty_pair && addresses_ok).then(|| html.replace(SLASH, "\\").replace(STAR, "*").replace(UNDER, "_"))
}

/// The level of a `# Title` line (one to six `#` and a space), if it is one.
fn typed_heading(s: &str) -> Option<usize> {
    let t = s.trim_start_matches(|c: char| c.is_whitespace() || c == '\u{a0}');
    let level = t.bytes().take_while(|&c| c == b'#').count();
    let rest = t[level..].trim();
    // An indented line (`&nbsp;` is how a page indents), or `# [default: x]`,
    // is a line of code or config.
    let indented = s[..s.len() - t.len()].chars().filter(|&c| c == '\u{a0}').count() >= 2;
    let annotation = rest.starts_with('[') && rest.ends_with(']');
    ((1..=6).contains(&level) && t[level..].starts_with(char::is_whitespace) && !rest.is_empty() && !indented && !annotation)
        .then_some(level)
}

/// A line that starts a Markdown list or is another heading.
fn starts_list_or_heading(s: &str) -> bool {
    let t = s.trim_start();
    typed_heading(t).is_some()
        || ["- ", "* ", "+ ", "• "].iter().any(|p| t.starts_with(p))
        || t.split_once(". ").is_some_and(|(n, _)| !n.is_empty() && n.len() < 3 && n.bytes().all(|c| c.is_ascii_digit()))
}

/// One line of text in a block: the tokens it spans, and its text.
struct Line {
    from: usize,
    to: usize,
    text: String,
    /// Holds a picture, a video or an embed.
    media: bool,
    /// Starts inside code or a link.
    literal_start: bool,
}

impl Line {
    fn new(from: usize) -> Line {
        Line { from, to: from, text: String::new(), media: false, literal_start: false }
    }

    fn blank(&self) -> bool {
        !self.media && self.text.trim_matches(|c: char| c.is_whitespace() || c == '\u{a0}').is_empty()
    }
}

/// A block of text between block tags: its lines, whether it holds a table, a
/// `<pre>` or an embed, and the level when it is a real heading's text.
struct TextBlock {
    lines: Vec<Line>,
    walled: bool,
    heading: Option<usize>,
    /// Inside a list item.
    in_item: bool,
}

/// What a line turns out to be.
#[derive(Clone, Copy, PartialEq)]
enum Mark {
    /// `# Title`: a heading of this level.
    Heading(usize),
    /// A real heading's text that still starts with its `##`.
    Marks(usize),
    /// `> text`.
    Quote,
}

/// A page's Markdown typed into the editor among real HTML: `html` with
/// that Markdown made HTML, or `html` itself when there is none.
///
/// - A text line `# Title` (one to six `#`) is a heading when it is alone in
///   its paragraph, the first line over a list or another heading, or after
///   a blank line, and the page has at least two such lines: one is no
///   proof, since a `# comment` line of a pasted config is a lone line too.
///   A real heading that still carries its marks (`<h3>## Title ##</h3>`)
///   loses them. `> text` alone in a paragraph is a quote, on a page that
///   has Markdown otherwise.
/// - Whole pairs of `**bold**`, `*italic*`, `` `code` ``, `~~strike~~` and
///   `[links](https://…)` in text are those; see [`typed_inline`].
///
/// Code, tables, embeds and link text are never touched, and neither is a
/// URL, `C#`, `#1234`, a `# [default: ...]` comment among config lines, or a
/// `**` that has no partner.
fn typed_markdown_in_html(html: &str) -> std::borrow::Cow<'_, str> {
    if !html.contains(['*', '_', '`', '~', '[', '#']) && !html.contains("&gt;") {
        return std::borrow::Cow::Borrowed(html);
    }
    let toks = tokens(html);
    // Whether each token is inside a literal tag, and inside a walled one.
    let (mut literal, mut walled) = (vec![false; toks.len()], vec![false; toks.len()]);
    let (mut lit_open, mut wall_open) = (0u32, 0u32);
    for (i, t) in toks.iter().enumerate() {
        if let Tok::Tag { name, closing, .. } = t {
            let n = name.as_str();
            let step = |depth: u32| if *closing { depth.saturating_sub(1) } else { depth + 1 };
            if LITERAL_TAGS.contains(&n) {
                lit_open = step(lit_open);
            }
            if WALLED_TAGS.contains(&n) {
                wall_open = step(wall_open);
            }
        }
        literal[i] = lit_open > 0;
        walled[i] = wall_open > 0;
    }
    // Blocks of lines.
    let mut blocks: Vec<TextBlock> = Vec::new();
    let mut lines: Vec<Line> = Vec::new();
    let mut cur = Line::new(0);
    let (mut block_walled, mut block_heading, mut block_in_item, mut items) = (false, None, false, 0u32);
    for (i, t) in toks.iter().enumerate() {
        match t {
            Tok::Text(s) => {
                let text = text_of(s);
                if cur.blank() && !text.trim_matches(|c: char| c.is_whitespace() || c == '\u{a0}').is_empty() {
                    cur.literal_start = literal[i];
                }
                cur.text.push_str(&text);
                block_walled |= walled[i];
            }
            Tok::Tag { name, closing, .. } if BLOCK_TAGS.contains(&name.as_str()) => {
                cur.to = i;
                lines.push(std::mem::replace(&mut cur, Line::new(i + 1)));
                blocks.push(TextBlock {
                    lines: std::mem::take(&mut lines),
                    walled: block_walled,
                    heading: block_heading.take(),
                    in_item: block_in_item,
                });
                if name == "li" {
                    items = if *closing { items.saturating_sub(1) } else { items + 1 };
                }
                block_in_item = items > 0;
                block_walled = walled[i];
                if !*closing && name.len() == 2 && name.starts_with('h') && name.as_bytes()[1].is_ascii_digit() {
                    block_heading = Some((name.as_bytes()[1] - b'0') as usize);
                }
            }
            Tok::Tag { name, .. } if name.as_str() == "br" => {
                cur.to = i;
                lines.push(std::mem::replace(&mut cur, Line::new(i + 1)));
            }
            Tok::Tag { name, .. } => {
                if matches!(name.as_str(), "img" | "video" | "source" | "embed" | "object") {
                    cur.media = true;
                }
            }
        }
    }
    cur.to = toks.len();
    lines.push(cur);
    blocks.push(TextBlock { lines, walled: block_walled, heading: block_heading, in_item: block_in_item });
    // Which lines read as headings or quotes.
    let mut marks: Vec<(&Line, Mark)> = Vec::new();
    let mut headings = 0;
    for block in blocks.iter().filter(|b| !b.walled) {
        let lines = &block.lines;
        if block.heading.is_some() {
            if let Some(first) = lines.iter().find(|l| !l.blank())
                && let Some(level) = typed_heading(&first.text)
            {
                marks.push((first, Mark::Marks(level)));
            }
            continue;
        }
        // A list item is not a place for a heading.
        if block.in_item {
            continue;
        }
        let content: Vec<usize> = (0..lines.len()).filter(|&i| !lines[i].blank() && !lines[i].literal_start).collect();
        for (n, &i) in content.iter().enumerate() {
            let l = &lines[i];
            let alone = content.len() == 1;
            if let Some(level) = typed_heading(&l.text) {
                let over_list = n == 0 && content.get(1).is_some_and(|&j| starts_list_or_heading(&lines[j].text));
                let after_blank = i > 0 && lines[i - 1].blank();
                if alone || over_list || after_blank {
                    marks.push((l, Mark::Heading(level)));
                    headings += 1;
                }
            } else if alone && l.text.trim_start().strip_prefix("> ").is_some_and(|q| !q.trim().is_empty()) {
                marks.push((l, Mark::Quote));
            }
        }
    }
    // One lone `# line` is no proof.
    let typed_page = headings >= 2;
    marks.retain(|(_, m)| !matches!(m, Mark::Heading(_)) || typed_page);
    // Text with Markdown in it.
    let mut inline: Vec<Option<String>> = vec![None; toks.len()];
    for (i, t) in toks.iter().enumerate() {
        if let Tok::Text(s) = t
            && !literal[i]
            && !walled[i]
        {
            inline[i] = typed_inline(&decode_entities(s));
        }
    }
    let evidence = typed_page || inline.iter().any(Option::is_some) || marks.iter().any(|(_, m)| matches!(m, Mark::Marks(_)));
    marks.retain(|(_, m)| *m != Mark::Quote || evidence);
    if marks.is_empty() && inline.iter().all(Option::is_none) {
        return std::borrow::Cow::Borrowed(html);
    }
    // Text rewritten by a mark, and the tags put around lines.
    let mut text: Vec<Option<String>> = vec![None; toks.len()];
    let mut before: Vec<&str> = vec![""; toks.len() + 1];
    let mut after: Vec<&str> = vec![""; toks.len() + 1];
    let words = |t: &Tok| match t {
        Tok::Text(s) => text_of(s),
        Tok::Tag { .. } => String::new(),
    };
    let blank = |s: &str| s.trim_matches(|c: char| c.is_whitespace() || c == '\u{a0}').is_empty();
    for (l, mark) in &marks {
        // The first text with something in it loses the marks.
        let Some(first) = (l.from..l.to).find(|&i| !blank(&words(&toks[i]))) else { continue };
        let plain = words(&toks[first]);
        let lead = plain.trim_start_matches(|c: char| c.is_whitespace() || c == '\u{a0}');
        let (level, wrap): (usize, Option<(&str, &str)>) = match mark {
            Mark::Heading(n) => (*n, Some((["<h1>", "<h2>", "<h3>", "<h4>", "<h5>", "<h6>"][n - 1], ["</h1>", "</h2>", "</h3>", "</h4>", "</h5>", "</h6>"][n - 1]))),
            Mark::Marks(n) => (*n, None),
            Mark::Quote => (0, Some(("<i>", "</i>"))),
        };
        let rest = if level > 0 {
            // The marks are all in this text.
            (lead.bytes().take_while(|&c| c == b'#').count() == level).then(|| lead[level..].trim_start())
        } else {
            lead.strip_prefix("> ").map(str::trim_start)
        };
        let Some(rest) = rest else { continue };
        text[first] = Some(esc(rest));
        if let Some((open, close)) = wrap {
            before[l.from] = open;
            after[l.to] = close;
        }
        // A closing run of marks (`## Title ##`).
        if level > 0
            && let Some(last) = (l.from..l.to).rev().find(|&i| !blank(&words(&toks[i])))
        {
            let base = text[last].as_deref().map(decode_entities).unwrap_or_else(|| words(&toks[last]));
            let t = base.trim_end();
            let open = t.trim_end_matches('#');
            if open.len() != t.len() && open.ends_with(' ') {
                text[last] = Some(esc(open.trim_end()));
            }
        }
    }
    let mut out = String::with_capacity(html.len() + 64);
    for (i, t) in toks.iter().enumerate() {
        out.push_str(before[i]);
        match t {
            Tok::Tag { raw, .. } => out.push_str(raw),
            Tok::Text(s) => match (&text[i], &inline[i]) {
                (Some(t), _) if !literal[i] => out.push_str(&typed_inline(&decode_entities(t)).unwrap_or_else(|| t.clone())),
                (Some(t), _) => out.push_str(t),
                (None, Some(h)) => out.push_str(h),
                (None, None) => out.push_str(s),
            },
        }
        out.push_str(after[i + 1]);
    }
    out.push_str(before[toks.len()]);
    std::borrow::Cow::Owned(out)
}

/// Markdown release notes (Modrinth, GitHub) as blocks, with lost line
/// breaks restored first.
pub fn parse_markdown_changelog(md: &str) -> Vec<Block> {
    parse_markdown(&restore_breaks(md))
}

/// The text of a changelog that is nothing but code (a `<pre>`, or
/// paragraphs of inline code), one line per block: someone's Markdown the
/// page shows in monospace. `None` when anything else is in it.
fn all_code_text(blocks: &[Block]) -> Option<String> {
    let mut out = Vec::new();
    for b in blocks {
        match &b.kind {
            Kind::Code => out.push(b.spans.iter().map(|s| s.text.as_str()).collect::<String>()),
            Kind::Para if b.spans.iter().all(|s| s.code && s.image.is_none()) => {
                out.push(b.spans.iter().map(|s| s.text.as_str()).collect::<String>())
            }
            _ => return None,
        }
    }
    (!out.is_empty()).then(|| out.join("\n"))
}

/// Whether `text` is Markdown rather than, say, a config snippet: it has a
/// `# Heading` (at the start, on a line, or run into the line) or two or
/// more `**bold**` pairs.
fn has_markdown(text: &str) -> bool {
    let t = text.trim_start();
    is_heading_start(t)
        || t.lines().any(|l| is_heading_start(l.trim_start()))
        || !heading_marks(t).is_empty()
        || t.matches("**").count() >= 4
}

/// `s` begins with `#` to `######` and a space.
fn is_heading_start(s: &str) -> bool {
    let n = s.chars().take_while(|&c| c == '#').count();
    (1..=6).contains(&n) && s[n..].starts_with(' ')
}

/// Byte offsets of heading marks (`## `) inside a line: after a space, or
/// glued to the text before (`done.## Next`) when two or more are (a lone
/// `C## x` proves nothing).
fn heading_marks(s: &str) -> Vec<usize> {
    let mut marks: Vec<usize> = s
        .match_indices(" #")
        .filter_map(|(i, _)| is_heading_start(&s[i + 1..]).then_some(i + 1))
        .collect();
    let glued = glued_heading_marks(s);
    if glued.len() >= 2 {
        marks.extend(glued);
        marks.sort_unstable();
    }
    marks
}

/// `##` to `######` and a space, right after text that is not a space or `#`.
fn glued_heading_marks(s: &str) -> Vec<usize> {
    let mut out = Vec::new();
    let mut prev: Option<char> = None;
    for (i, c) in s.char_indices() {
        if c == '#' && prev.is_some_and(|p| !p.is_whitespace() && p != '#') {
            let n = s[i..].chars().take_while(|&c| c == '#').count();
            let after = s[i + n..].strip_prefix(' ');
            if (2..=6).contains(&n) && after.and_then(|a| a.chars().next()).is_some_and(|a| !a.is_whitespace()) {
                out.push(i);
            }
        }
        prev = Some(c);
    }
    out
}

/// Whether the `- ` at byte `i` is a list item glued to the text before it
/// (`translation- The mod`, `right.- /dev`): a word then `- ` and a capital,
/// or a sentence end then `- ` and anything.
fn glued_bullet(s: &str, i: usize) -> bool {
    let Some(item) = s[i..].strip_prefix("- ").and_then(|a| a.chars().next()) else {
        return false;
    };
    let Some(prev) = s[..i].chars().next_back() else {
        return false;
    };
    !item.is_whitespace()
        && ((prev.is_alphabetic() || prev == '`') && item.is_uppercase() || matches!(prev, '.' | '!' | '?' | ')'))
}

/// Markdown that lost its line breaks (they became spaces somewhere on the
/// way: `# Changelog  ## [5.1.0]  ### Added - Boulders ...`) with them put
/// back: before a heading mark, before `- ` followed by a capital letter or
/// a link, and at runs of two or more spaces. Text that still has line
/// breaks is returned as it is.
///
/// Some text lost its breaks without leaving even a space (`New### Fixes-
/// Fixed a bug.- Another`). With two or more such joins, the spaces are
/// real ones, so only the joins are split: a ` - ` in a sentence stays.
pub fn restore_breaks(original: &str) -> String {
    if original.trim().contains('\n') {
        return original.to_string();
    }
    // Markdown whose markers were escaped on the way (`\## Title \* item`): the
    // marks are what the author typed, so they are read as marks.
    let unescaped = unescape_markers(original);
    let md = unescaped.as_ref();
    if !has_markdown(md) {
        return original.to_string();
    }
    let flat_headings = !heading_marks(md).is_empty() || is_heading_start(md.trim_start());
    let mut out = String::with_capacity(md.len() + 32);
    let marks = heading_marks(md);
    let glued_bullets = md.match_indices("- ").filter(|&(i, _)| glued_bullet(md, i)).count();
    let no_spaces = glued_heading_marks(md).len() >= 2 || glued_bullets >= 2;
    let b = md.as_bytes();
    let mut i = 0;
    while i < md.len() {
        let c = md[i..].chars().next().unwrap();
        if marks.binary_search(&i).is_ok() {
            // The space before the mark is already out.
            out.truncate(out.trim_end().len());
            out.push_str("\n\n");
        } else if no_spaces {
            if c == '-' && glued_bullet(md, i) {
                out.push('\n');
            }
        } else if c == ' ' {
            let run = b[i..].iter().take_while(|&&c| c == b' ').count();
            let after = &md[i + run..];
            // `* ` and `+ ` too, but only in text that has headings run into it.
            let bullet = (after.starts_with("- ") || flat_headings && (after.starts_with("* ") || after.starts_with("+ ")))
                && after[2..].chars().next().is_some_and(|n| n.is_uppercase() || n == '[' || n == '`');
            if run >= 2 {
                out.truncate(out.trim_end().len());
                out.push_str("\n\n");
                i += run;
                continue;
            } else if bullet {
                out.truncate(out.trim_end().len());
                out.push('\n');
                i += 1;
                continue;
            }
        }
        out.push(c);
        i += c.len_utf8();
    }
    out
}

/// `md` with the backslash taken off the heading, bullet and plus marks that were
/// escaped (`\## `, `\* `, `\- `, `\+ `) at the start of the text or after a space,
/// when there are two or more (one is no proof). Text that has fewer is
/// returned as it is.
fn unescape_markers(md: &str) -> std::borrow::Cow<'_, str> {
    let b = md.as_bytes();
    // (where the backslash is, where the mark ends)
    let mut marks: Vec<(usize, usize)> = Vec::new();
    for i in md.match_indices('\\').map(|(i, _)| i).filter(|&i| i == 0 || b[i - 1] == b' ') {
        let run = b[i + 1..].iter().take_while(|&&c| c == b'#').count();
        let ok = if run > 0 { run <= 6 } else { matches!(b.get(i + 1), Some(b'*' | b'-' | b'+')) };
        let end = i + 1 + run.max(1);
        if ok && b.get(end) == Some(&b' ') {
            marks.push((i, end));
        }
    }
    if marks.len() < 2 {
        return std::borrow::Cow::Borrowed(md);
    }
    let mut out = String::with_capacity(md.len());
    let mut at = 0;
    for (i, end) in marks {
        out.push_str(&md[at..i]);
        out.push_str(&md[i + 1..end]);
        at = end;
    }
    out.push_str(&md[at..]);
    std::borrow::Cow::Owned(out)
}

/// Entities an editor escaped twice, which would show as typed (`-&amp;gt;` is
/// `-&gt;` on the page, `&amp;amp;` is `&amp;`).
const DOUBLE_ENTITIES: [&str; 9] =
    ["&amp;gt;", "&amp;lt;", "&amp;quot;", "&amp;apos;", "&amp;#39;", "&amp;#x27;", "&amp;#34;", "&amp;#x22;", "&amp;amp;"];

/// `html` of a CurseForge page with those entities escaped once, so they read
/// as the character: an arrow in a jar list (`a.jar -&amp;gt; b.jar`), an
/// ampersand in a link's text. A `<pre>` is a sample and stays as it is; in
/// `<code>` only an angle-bracket placeholder (`&amp;lt;save name&amp;gt;`) is read,
/// since a sample of HTML there shows its entities on purpose. Addresses in
/// tags lose the same doubled `&amp;amp;`. Markdown is not touched: there `&amp;gt;`
/// typed by the author is what they want shown.
fn unescape_twice(html: &str) -> std::borrow::Cow<'_, str> {
    if !DOUBLE_ENTITIES.iter().any(|d| html.contains(d)) {
        return std::borrow::Cow::Borrowed(html);
    }
    let mut out = String::with_capacity(html.len());
    let (mut pre, mut code) = (0u32, 0u32);
    for tok in tokens(html) {
        match tok {
            Tok::Tag { raw, name, closing } => {
                let depth = match name.as_str() {
                    "pre" => Some(&mut pre),
                    "code" => Some(&mut code),
                    _ => None,
                };
                if let Some(d) = depth {
                    *d = if closing { d.saturating_sub(1) } else { *d + 1 };
                }
                out.push_str(&raw.replace("&amp;amp;", "&amp;"));
            }
            Tok::Text(t) if pre > 0 => out.push_str(t),
            Tok::Text(t) if code > 0 => out.push_str(&unescape_placeholders(t)),
            Tok::Text(t) => {
                let mut t = t.to_string();
                for d in DOUBLE_ENTITIES {
                    t = t.replace(d, &format!("&{}", &d[5..]));
                }
                out.push_str(&t);
            }
        }
    }
    std::borrow::Cow::Owned(out)
}

/// `&amp;lt;name&amp;gt;` in code text as `&lt;name&gt;`, for a short plain name.
fn unescape_placeholders(t: &str) -> String {
    let mut out = String::with_capacity(t.len());
    let mut rest = t;
    while let Some(i) = rest.find("&amp;lt;") {
        let after = &rest[i + 8..];
        let name = after.find("&amp;gt;").map(|j| &after[..j]).filter(|n| {
            n.len() <= 40
                && n.starts_with(|c: char| c.is_ascii_alphabetic())
                && n.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, ' ' | '_' | '.' | '-'))
        });
        match name {
            Some(n) => {
                out.push_str(&rest[..i]);
                out.push_str("&lt;");
                out.push_str(n);
                out.push_str("&gt;");
                rest = &after[n.len() + 8..];
            }
            None => {
                out.push_str(&rest[..i + 8]);
                rest = after;
            }
        }
    }
    out.push_str(rest);
    out
}

/// Whether parsed HTML still holds Markdown as plain text: a `# Heading`
/// line when the page has no real headings, `**bold**` / `` `code` `` typed
/// in two or more blocks, or a line starting with an escaped marker (`\- `,
/// `\## `): who escapes one is writing Markdown.
fn looks_like_markdown(blocks: &[Block]) -> bool {
    if blocks.iter().any(|b| matches!(b.kind, Kind::Para | Kind::Bullet(_) | Kind::Numbered(_)) && b.spans.first().is_some_and(|s| s.image.is_none() && !s.code && ["\\-", "\\*", "\\+", "\\#", "\\>"].iter().any(|e| s.text.trim_start().starts_with(e)))) {
        return true;
    }
    if blocks.iter().any(|b| matches!(b.kind, Kind::Heading(_) | Kind::Code)) {
        return false;
    }
    let text = |b: &Block| -> String {
        b.spans.iter().filter(|s| s.image.is_none() && !s.code).map(|s| s.text.as_str()).collect()
    };
    let mut marked = 0;
    for b in blocks.iter().filter(|b| matches!(b.kind, Kind::Para | Kind::Bullet(_) | Kind::Numbered(_))) {
        let t = text(b);
        let t = t.trim_start();
        let hashes = t.chars().take_while(|&c| c == '#').count();
        if (1..=6).contains(&hashes) && t[hashes..].starts_with(' ') {
            return true;
        }
        let pairs = |m: &str| t.matches(m).count() >= 2;
        if pairs("**") || pairs("`") {
            marked += 1;
        }
    }
    marked >= 2
}

/// `html` as text lines for [`parse_markdown`]: block ends and `<br>` become
/// line breaks, links and images stay tags, bold and code become `**` and
/// backticks, other tags go, entities decode.
fn html_to_lines(html: &str) -> String {
    let mut out = String::with_capacity(html.len());
    let mut rest = html;
    // Where the outermost open `<b>` put its `**` (and how deep bold is), so
    // the closing mark can sit against the text: `**a **b` is not bold.
    let mut bold_at: Option<usize> = None;
    let mut bold_depth = 0usize;
    while let Some(i) = rest.find('<') {
        out.push_str(&decode_entities(&rest[..i]));
        rest = &rest[i..];
        let end = rest.find('>').map_or(rest.len(), |e| e + 1);
        let tag = &rest[..end];
        let closing = tag.starts_with("</");
        let name: String = tag
            .trim_start_matches('<')
            .trim_start_matches('/')
            .chars()
            .take_while(|c| c.is_ascii_alphanumeric())
            .collect::<String>()
            .to_ascii_lowercase();
        match name.as_str() {
            // Italics and strikethrough pass through as the tags the block
            // parser knows; `<u>` has no counterpart in the block model.
            "a" | "img" | "em" | "i" | "s" | "del" | "strike" => out.push_str(tag),
            // Bold and code are Markdown too: dropping them would also let
            // `<mode>` in a code span read as a tag.
            "strong" | "b" if !closing => {
                if bold_depth == 0 {
                    bold_at = Some(out.len());
                }
                bold_depth += 1;
            }
            "strong" | "b" => {
                bold_depth = bold_depth.saturating_sub(1);
                if bold_depth == 0
                    && let Some(at) = bold_at.take()
                {
                    // Spaces inside the marks move out, and an empty pair
                    // is dropped: `** **` would show as typed.
                    let inner = out.split_off(at);
                    let text = inner.trim();
                    if text.is_empty() {
                        out.push_str(&inner);
                    } else {
                        let lead = &inner[..inner.len() - inner.trim_start().len()];
                        let trail = &inner[inner.trim_end().len()..];
                        out.push_str(lead);
                        out.push_str("**");
                        out.push_str(text);
                        out.push_str("**");
                        out.push_str(trail);
                    }
                }
            }
            "code" | "tt" | "kbd" | "samp" | "var" => out.push('`'),
            "br" | "li" | "tr" | "h1" | "h2" | "h3" | "h4" | "h5" | "h6" | "p" | "div" | "ul" | "ol" => {
                if closing || name == "br" {
                    out.push('\n');
                }
            }
            _ => {}
        }
        rest = &rest[end..];
    }
    out.push_str(&decode_entities(rest));
    // An unclosed `<b>` still shows its text, as the HTML reader does.
    out
}

/// Markdown (Modrinth changelogs and descriptions) as blocks. Converted to
/// the HTML subset [`parse`] understands; raw HTML in the text passes through.
pub fn parse_markdown(md: &str) -> Vec<Block> {
    parse(&markdown_to_html(md))
}

/// The character (`` ` `` or `~`) and length of a line that opens a fenced
/// code block: three or more of them, then an optional language ("```rust").
/// A backtick fence has no backtick after it: "```text```" on one line is
/// inline code. Taking it for a fence turned every later fence inside out, so
/// a description showed its text as code and its code as text.
fn fence_open(line: &str) -> Option<(u8, usize)> {
    let t = line.trim();
    let ch = *t.as_bytes().first().filter(|&&c| c == b'`' || c == b'~')?;
    let n = t.bytes().take_while(|&c| c == ch).count();
    (n >= 3 && (ch == b'~' || !t[n..].contains('`'))).then_some((ch, n))
}

/// Whether `line` closes a fence of `n` of `ch`: a run of it at least as long
/// and nothing else (so a ``` line inside a ```` fence is code).
fn fence_close(line: &str, ch: u8, n: usize) -> bool {
    let t = line.trim();
    t.len() >= n && t.bytes().all(|c| c == ch)
}

/// An ATX heading (`## Title`, `## Title ##`, a bare `##`): its level and
/// text. The marks need a space, a tab or the end of the line after them, so
/// `#1234` and `#hashtag` are text.
fn atx_heading(trimmed: &str) -> Option<(usize, &str)> {
    let level = trimmed.bytes().take_while(|&c| c == b'#').count();
    let rest = &trimmed[level..];
    if !(1..=6).contains(&level) || !(rest.is_empty() || rest.starts_with([' ', '\t'])) {
        return None;
    }
    let mut text = rest.trim();
    // A closing run of `#` (`## Title ##`) is not part of the title.
    let open = text.trim_end_matches('#');
    if open.is_empty() || open.ends_with([' ', '\t']) {
        text = open.trim_end();
    }
    Some((level, text))
}

/// A thematic break: three or more `-`, `*` or `_`, alone on the line (spaces
/// allowed between them).
fn is_rule(trimmed: &str) -> bool {
    let mut marks = trimmed.chars().filter(|c| !c.is_whitespace());
    let Some(first) = marks.next().filter(|c| matches!(c, '-' | '*' | '_')) else {
        return false;
    };
    let rest: Vec<char> = marks.collect();
    rest.len() >= 2 && rest.iter().all(|&c| c == first)
}

/// Whether the lines of `para` end inside an HTML tag (`<img` ... `src="x"`).
fn open_tag(para: &[String]) -> bool {
    para.iter().rev().find_map(|l| l.rfind(['<', '>']).map(|i| l.as_bytes()[i] == b'<')).unwrap_or(false)
}

/// `line` without the `\` that ends it when that is a hard line break (an
/// odd number of backslashes, and a line of text follows).
fn hard_break<'a>(line: &'a str, more: Option<&&str>) -> Option<&'a str> {
    let slashes = line.bytes().rev().take_while(|&c| c == b'\\').count();
    (slashes % 2 == 1 && more.is_some_and(|m| !m.trim().is_empty())).then(|| &line[..line.len() - 1])
}

/// The text after the `>` of a quoted line (`> text`, `>text`, a bare `>`).
/// A `>` run into other punctuation (`>_<`, `>=`) is not a quote.
fn quote_body(trimmed: &str) -> Option<&str> {
    let rest = trimmed.strip_prefix('>')?;
    match rest.chars().next() {
        None | Some(' ' | '\t') => Some(rest.strip_prefix([' ', '\t']).unwrap_or(rest)),
        Some(c) if c.is_alphanumeric() || matches!(c, '>' | '#' | '*' | '-' | '`' | '[' | '!' | '|') => Some(rest),
        _ => None,
    }
}

fn markdown_to_html(md: &str) -> String {
    // Reference links: `[label]: url` lines name a link's address and show
    // nothing themselves.
    let mut refs = Refs::new();
    let mut lines: Vec<&str> = Vec::new();
    let mut fence: Option<(u8, usize)> = None;
    for raw in md.lines() {
        match fence {
            Some((ch, n)) => {
                if fence_close(raw, ch, n) {
                    fence = None;
                }
            }
            None => {
                if let Some(f) = fence_open(raw) {
                    fence = Some(f);
                } else if let Some((label, url)) = ref_def(raw) {
                    refs.entry(label).or_insert(url);
                    continue;
                }
            }
        }
        lines.push(raw);
    }
    md_blocks(&lines, &refs, false)
}

/// `lines` of Markdown as HTML. Inside a block quote (`quote`), paragraph
/// text is italic and every line is a paragraph of its own; headings, lists,
/// code and tables in it come out as they do outside.
fn md_blocks(lines: &[&str], refs: &Refs, quote: bool) -> String {
    let inl = |s: &str| inline_md_with(s, refs, 0);
    let mut out = String::new();
    let mut para: Vec<String> = Vec::new();
    // Open lists, as (indentation width, numbered?).
    let mut lists: Vec<(usize, bool)> = Vec::new();
    let mut fence: Option<(u8, usize)> = None;
    let mut in_table = false;
    // The last list item: where it starts in `out`, its text, and where it ends.
    let mut last_item: Option<(usize, String, usize)> = None;
    // Quoted text is italic.
    let quoted = |text: String| if quote { format!("<i>{text}</i>") } else { text };
    let flush_para = |out: &mut String, para: &mut Vec<String>| {
        if !para.is_empty() {
            out.push_str(&format!("<p>{}</p>", quoted(inl(&para.join(" ")))));
            para.clear();
        }
    };
    let close_lists = |out: &mut String, lists: &mut Vec<(usize, bool)>, to: usize| {
        while lists.len() > to {
            let (_, numbered) = lists.pop().unwrap();
            out.push_str(if numbered { "</ol>" } else { "</ul>" });
        }
    };
    let close_table = |out: &mut String, in_table: &mut bool| {
        if *in_table {
            out.push_str("</table>");
            *in_table = false;
        }
    };
    let mut next = 0;
    while next < lines.len() {
        let raw = lines[next];
        next += 1;
        let mut line = raw.trim_end();
        let hard = hard_break(line, lines.get(next));
        if let Some(stripped) = hard.filter(|_| fence.is_none()) {
            line = stripped.trim_end();
        }
        if let Some((ch, n)) = fence {
            if fence_close(line, ch, n) {
                out.push_str("</pre>");
                fence = None;
            } else {
                out.push_str(&line.replace('&', "&amp;").replace('<', "&lt;"));
                out.push('\n');
            }
            continue;
        }
        if let Some(f) = fence_open(line) {
            flush_para(&mut out, &mut para);
            close_table(&mut out, &mut in_table);
            out.push_str("<pre>");
            fence = Some(f);
            continue;
        }
        let trimmed = line.trim_start();
        let indent = line.len() - trimmed.len();
        // GitHub-style tables: rows of cells between pipes.
        if trimmed.starts_with('|') && trimmed.len() > 1 {
            let inner = trimmed.trim_matches('|');
            if inner
                .chars()
                .all(|c| matches!(c, '-' | ':' | '|' | ' '))
            {
                continue; // the header separator
            }
            flush_para(&mut out, &mut para);
            close_lists(&mut out, &mut lists, 0);
            if !in_table {
                out.push_str("<table>");
                in_table = true;
            }
            out.push_str("<tr>");
            for cell in split_cells(inner) {
                out.push_str("<td>");
                out.push_str(&inl(cell.trim()));
                out.push_str("</td>");
            }
            out.push_str("</tr>");
            continue;
        }
        close_table(&mut out, &mut in_table);
        if trimmed.is_empty() {
            flush_para(&mut out, &mut para);
            close_lists(&mut out, &mut lists, 0);
            continue;
        }
        if let Some((level, title)) = atx_heading(trimmed) {
            flush_para(&mut out, &mut para);
            close_lists(&mut out, &mut lists, 0);
            out.push_str(&format!("<h{level}>{}</h{level}>", inl(title)));
            continue;
        }
        // `Title` over a line of `=` is a heading too.
        if !para.is_empty() && trimmed.bytes().all(|c| c == b'=') {
            let title = inl(&para.join(" "));
            para.clear();
            out.push_str(&format!("<h1>{title}</h1>"));
            continue;
        }
        if is_rule(trimmed) {
            flush_para(&mut out, &mut para);
            close_lists(&mut out, &mut lists, 0);
            out.push_str("<hr>");
            continue;
        }
        let bullet = ["- ", "* ", "+ "]
            .iter()
            .find_map(|b| trimmed.strip_prefix(b))
            .map(|item| (item, false))
            .or_else(|| {
                let digits = trimmed.chars().take_while(char::is_ascii_digit).count();
                (digits > 0)
                    .then(|| trimmed[digits..].strip_prefix(". "))
                    .flatten()
                    .map(|item| (item, true))
            });
        // `- ## Title`: the title is a heading, not a bullet.
        if let Some((item, _)) = bullet
            && let Some((level, title)) = atx_heading(item.trim_start())
        {
            flush_para(&mut out, &mut para);
            close_lists(&mut out, &mut lists, 0);
            out.push_str(&format!("<h{level}>{}</h{level}>", inl(title)));
            last_item = None;
            continue;
        }
        if let Some((item, numbered)) = bullet {
            flush_para(&mut out, &mut para);
            while lists.last().is_some_and(|&(d, _)| indent < d) {
                let (_, n) = lists.pop().unwrap();
                out.push_str(if n { "</ol>" } else { "</ul>" });
            }
            if lists.last().is_none_or(|&(d, _)| indent > d) {
                lists.push((indent, numbered));
                out.push_str(if numbered { "<ol>" } else { "<ul>" });
            }
            let at = out.len();
            out.push_str(&format!("<li>{}</li>", quoted(inl(item))));
            last_item = Some((at, item.to_string(), out.len()));
            continue;
        }
        if !lists.is_empty() && indent > 0 {
            // A quote in a list item is shown where it is.
            if !open_tag(&para)
                && let Some(first) = quote_body(trimmed)
            {
                let mut inner = vec![first];
                while let Some(more) = lines.get(next).and_then(|l| quote_body(l.trim_start())) {
                    inner.push(more);
                    next += 1;
                }
                out.push_str(&md_blocks(&inner, refs, true));
                continue;
            }
            // The rest of a list item's text: the next line of the same item
            // (set again, so `**bold**` can span the break).
            match last_item.take() {
                Some((at, text, end)) if out.len() == end => {
                    out.truncate(at);
                    let text = format!("{text} {trimmed}");
                    out.push_str(&format!("<li>{}</li>", quoted(inl(&text))));
                    last_item = Some((at, text, out.len()));
                }
                _ => out.push_str(&format!("<li>{}</li>", quoted(inl(trimmed)))),
            }
            continue;
        }
        close_lists(&mut out, &mut lists, 0);
        // (A line that starts with `>` inside a tag spread over lines is that tag's end.)
        if !open_tag(&para)
            && let Some(first) = quote_body(trimmed)
        {
            flush_para(&mut out, &mut para);
            let mut inner = vec![first];
            while let Some(more) = lines.get(next).and_then(|l| quote_body(l.trim_start())) {
                inner.push(more);
                next += 1;
            }
            out.push_str(&md_blocks(&inner, refs, true));
            continue;
        }
        para.push(trimmed.to_string());
        if quote || hard.is_some() || raw.ends_with("  ") {
            flush_para(&mut out, &mut para);
        }
    }
    flush_para(&mut out, &mut para);
    close_lists(&mut out, &mut lists, 0);
    close_table(&mut out, &mut in_table);
    if fence.is_some() {
        out.push_str("</pre>");
    }
    out
}

/// Table cells split on pipes that aren't inside inline code or escaped.
fn split_cells(row: &str) -> Vec<String> {
    let mut cells = vec![String::new()];
    let mut code = false;
    let mut chars = row.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\\' if chars.peek() == Some(&'|') => {
                cells.last_mut().unwrap().push('|');
                chars.next();
            }
            '`' => {
                code = !code;
                cells.last_mut().unwrap().push(c);
            }
            '|' if !code => cells.push(String::new()),
            _ => cells.last_mut().unwrap().push(c),
        }
    }
    cells
}

/// Reference link addresses by label ([`ref_key`]).
type Refs = std::collections::HashMap<String, String>;

/// A reference label as it is looked up: case and spacing don't count.
fn ref_key(label: &str) -> String {
    label.split_whitespace().collect::<Vec<_>>().join(" ").to_lowercase()
}

/// A `[label]: url "title"` line: the label's key and the address. Only an
/// address that reads as one counts, so a changelog's "[1]: Fixed a crash"
/// stays text.
fn ref_def(line: &str) -> Option<(String, String)> {
    let t = line.trim_start();
    if line.len() - t.len() > 3 {
        return None;
    }
    let (label, rest) = t.strip_prefix('[')?.split_once("]:")?;
    if label.trim().is_empty() || label.contains(['[', ']']) {
        return None;
    }
    let rest = rest.trim();
    let (url, title) = match rest.strip_prefix('<') {
        Some(r) => {
            let (u, t) = r.split_once('>')?;
            (u, t.trim())
        }
        None => rest.split_once(char::is_whitespace).map_or((rest, ""), |(u, t)| (u, t.trim())),
    };
    let address = ["http://", "https://", "//", "/", "#", "mailto:"].iter().any(|p| url.starts_with(p));
    let titled = title.is_empty() || title.starts_with(['"', '\'', '(']);
    (address && titled).then(|| (ref_key(label), url.to_string()))
}

/// The longest link text read; a `[` with no `]` near it is plain text.
/// Scanning to the end for every `[` of a long text took quadratic time.
const MAX_LINK_TEXT: usize = 4096;

/// How deep links nest in links (an image in a link is one level).
const MAX_INLINE_DEPTH: u32 = 4;

/// `[text](url "title")` at the start of `s`, with nested brackets (an image
/// inside a link) allowed, or a reference link (`[text][label]`,
/// `[text][]`, `[label]`) to an address in `refs`: the text, the url and
/// the length consumed.
fn link_at<'a>(s: &'a str, refs: &Refs) -> Option<(&'a str, String, usize)> {
    let mut depth = 0usize;
    let mut close = None;
    let mut escaped = false;
    for (i, c) in s.char_indices() {
        if i > MAX_LINK_TEXT {
            break;
        }
        if std::mem::take(&mut escaped) {
            continue;
        }
        match c {
            '\\' => escaped = true,
            '[' => depth += 1,
            ']' => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    close = Some(i);
                    break;
                }
            }
            _ => {}
        }
    }
    let close = close?;
    let text = s.get(1..close)?;
    let after = &s[close + 1..];
    if after.starts_with('(') {
        if let Some((url, end)) = link_destination(after) {
            return Some((text, url.to_string(), close + 1 + end));
        }
        let end = after.find(')')?;
        let mut url = &after[1..end];
        if let Some((u, _)) = url.split_once(' ') {
            url = u;
        }
        let url = url.trim_matches(|c| c == '<' || c == '>');
        return Some((text, url.to_string(), close + 1 + end + 1));
    }
    if refs.is_empty() {
        return None;
    }
    if let Some(label) = after.strip_prefix('[').and_then(|a| a.split_once(']')).map(|(l, _)| l)
        && !label.contains('[')
    {
        let key = if label.trim().is_empty() { text } else { label };
        return refs.get(&ref_key(key)).map(|u| (text, u.clone(), close + 1 + label.len() + 2));
    }
    refs.get(&ref_key(text)).map(|u| (text, u.clone(), close + 1))
}

/// The address and length of an inline link's `(destination "title")` at the
/// start of `after`: `<...>` may hold anything but `>`, a plain one may hold
/// balanced parentheses (`x_(y)`), and a title may follow.
fn link_destination(after: &str) -> Option<(&str, usize)> {
    let body = after.strip_prefix('(')?;
    let (url, rest) = if let Some(angled) = body.strip_prefix('<') {
        let end = angled.find(['>', '\n'])?;
        if angled.as_bytes()[end] != b'>' {
            return None;
        }
        (&angled[..end], &angled[end + 1..])
    } else {
        let mut depth = 0usize;
        let mut end = body.len();
        for (i, c) in body.char_indices() {
            match c {
                '(' => depth += 1,
                ')' if depth == 0 => {
                    end = i;
                    break;
                }
                ')' => depth -= 1,
                c if c.is_whitespace() => {
                    end = i;
                    break;
                }
                _ => {}
            }
        }
        (&body[..end], &body[end..])
    };
    let rest = rest.trim_start();
    let rest = match rest.chars().next() {
        Some(q @ ('"' | '\'')) => {
            let close = rest[1..].find(q)?;
            rest[1 + close + 1..].trim_start()
        }
        _ => rest,
    };
    rest.starts_with(')').then(|| (url, after.len() - rest.len() + 1))
}

/// CJK punctuation and fullwidth signs (`、。「」（）！`).
fn fullwidth_punct(c: char) -> bool {
    !c.is_alphanumeric() && matches!(c as u32, 0x3000..=0x303F | 0xFF00..=0xFFEF)
}

/// A kana, hangul or ideograph letter.
fn cjk_letter(c: char) -> bool {
    matches!(c as u32, 0x3040..=0x30FF | 0x3400..=0x4DBF | 0x4E00..=0x9FFF | 0xAC00..=0xD7AF | 0xF900..=0xFAFF)
}

/// Whether a run of `*` or `_` between `prev` and `next` may open and may
/// close emphasis (CommonMark's flanking rules): `2 * 3` and `snake_case`
/// are not emphasis, `*this*` and `_this_` are.
fn emphasis_sides(prev: char, next: char, underscore: bool) -> (bool, bool) {
    let punct = |c: char| !c.is_alphanumeric() && !c.is_whitespace();
    let left = !next.is_whitespace() && (!punct(next) || prev.is_whitespace() || punct(prev));
    let right = !prev.is_whitespace() && (!punct(prev) || next.is_whitespace() || punct(next));
    if underscore {
        (left && (!right || punct(prev)), right && (!left || punct(next)))
    } else {
        // CJK text has no spaces: `**例如。**这是` closes after fullwidth
        // punctuation that a letter follows, and `是**（注意）**` opens before it.
        (
            left || !next.is_whitespace() && fullwidth_punct(next) && cjk_letter(prev),
            right || !prev.is_whitespace() && fullwidth_punct(prev) && cjk_letter(next),
        )
    }
}

/// Inline Markdown: code, images, links, bold, italics, strikethrough.
/// `depth` counts links inside links.
fn inline_md_with(s: &str, refs: &Refs, depth: u32) -> String {
    inline_md_run(s, refs, depth).0
}

/// [`inline_md_with`], and whether bold, italics or strikethrough was still
/// open at the end of the text, where it was closed for the HTML.
fn inline_md_run(s: &str, refs: &Refs, depth: u32) -> (String, bool) {
    if depth > MAX_INLINE_DEPTH {
        return (s.replace('<', "&lt;"), false);
    }
    let mut out = String::new();
    let b = s.as_bytes();
    let mut i = 0;
    let mut bold = false;
    let mut italic = false;
    let mut strike = false;
    // How many of each marker are left from here on, so an opener with no
    // closer after it stays text (a `*` footnote mark must not slant the
    // rest of the paragraph).
    let mut stars_left = s.bytes().filter(|&c| c == b'*').count();
    let mut unders_left = s.bytes().filter(|&c| c == b'_').count();
    let last_tilde = s.rfind("~~");
    while i < b.len() {
        let rest = &s[i..];
        // A backslash before punctuation makes it plain text (`\*`, `\[`, `\_`).
        if rest.starts_with('\\')
            && let Some(c) = rest[1..].chars().next().filter(char::is_ascii_punctuation)
        {
            match c {
                '*' => stars_left -= 1,
                '_' => unders_left -= 1,
                _ => {}
            }
            match c {
                '<' => out.push_str("&lt;"),
                '&' => out.push_str("&amp;"),
                _ => out.push(c),
            }
            i += 2;
            continue;
        }
        // An autolink: `<https://…>`.
        if (rest.starts_with("<http://") || rest.starts_with("<https://"))
            && let Some(end) = rest.find('>')
            && !rest[1..end].contains(char::is_whitespace)
        {
            let u = &rest[1..end];
            stars_left -= u.bytes().filter(|&c| c == b'*').count();
            unders_left -= u.bytes().filter(|&c| c == b'_').count();
            out.push_str(&format!(
                "<a href=\"{}\">{}</a>",
                u.replace('&', "&amp;").replace('"', "%22"),
                u.replace('&', "&amp;")
            ));
            i += end + 1;
            continue;
        }
        // Raw HTML passes through whole: a `*` or `_` in an address is not
        // emphasis.
        if rest.starts_with('<')
            && rest[1..].starts_with(|c: char| c.is_ascii_alphabetic() || c == '/')
            && let Some(end) = rest.find('>')
        {
            let tag = &rest[..=end];
            stars_left -= tag.bytes().filter(|&c| c == b'*').count();
            unders_left -= tag.bytes().filter(|&c| c == b'_').count();
            out.push_str(tag);
            i += end + 1;
            continue;
        }
        if rest.starts_with('`') {
            // A span opens with a run of backticks and closes at the next
            // run of the same length, so ```text``` is one span too.
            let n = rest.bytes().take_while(|&c| c == b'`').count();
            let ticks = &rest[..n];
            let body = &rest[n..];
            let close = body.match_indices(ticks).find(|(at, _)| {
                // A longer run is a different delimiter.
                !body[..*at].ends_with('`') && !body[at + n..].starts_with('`')
            });
            if let Some((end, _)) = close {
                let code = &body[..end];
                stars_left -= code.bytes().filter(|&c| c == b'*').count();
                unders_left -= code.bytes().filter(|&c| c == b'_').count();
                out.push_str(&format!(
                    "<code>{}</code>",
                    code.trim().replace('&', "&amp;").replace('<', "&lt;")
                ));
                i += n + end + n;
                continue;
            }
            // No closing run: the ticks are plain text.
            out.push_str(ticks);
            i += n;
            continue;
        }
        let link = if rest.starts_with("![") {
            link_at(&rest[1..], refs).map(|(alt, url, used)| {
                // `#w=16` is the width [`to_markdown`] keeps with a picture.
                let (src, width) = crate::imgcache::split_width(&url);
                let size = width.map(|w| format!(" width=\"{w}\"")).unwrap_or_default();
                let html = format!("<img src=\"{}\"{size} alt=\"{}\">", src.replace('"', "%22"), alt.replace('"', "&quot;"));
                (html, used + 1)
            })
        } else if rest.starts_with('[') {
            link_at(rest, refs).map(|(text, url, used)| {
                let html =
                    format!("<a href=\"{}\">{}</a>", url.replace('"', "%22"), inline_md_with(text, refs, depth + 1));
                (html, used)
            })
        } else {
            None
        };
        if let Some((html, used)) = link {
            let taken = &rest[..used];
            stars_left -= taken.bytes().filter(|&c| c == b'*').count();
            unders_left -= taken.bytes().filter(|&c| c == b'_').count();
            out.push_str(&html);
            i += used;
            continue;
        }
        if rest.starts_with("~~") {
            let next = rest[2..].chars().next().unwrap_or(' ');
            if strike {
                out.push_str("</del>");
                strike = false;
            } else if !next.is_whitespace() && last_tilde.is_some_and(|l| l > i + 1) {
                out.push_str("<del>");
                strike = true;
            } else {
                out.push_str("~~");
            }
            i += 2;
            continue;
        }
        if rest.starts_with(['*', '_']) {
            let c = b[i];
            let n = rest.bytes().take_while(|&x| x == c).count();
            let prev = s[..i].chars().next_back().unwrap_or(' ');
            let next = rest[n..].chars().next().unwrap_or(' ');
            let (can_open, can_close) = emphasis_sides(prev, next, c == b'_');
            // Markers of this kind after this run.
            let after = if c == b'*' { &mut stars_left } else { &mut unders_left };
            *after -= n;
            let after = *after;
            let mut left = n;
            while left > 0 {
                if left >= 2 && bold && can_close {
                    out.push_str("</strong>");
                    bold = false;
                    left -= 2;
                } else if left >= 2 && !bold && can_open && after >= 2 {
                    out.push_str("<strong>");
                    bold = true;
                    left -= 2;
                } else if italic && can_close {
                    out.push_str("</em>");
                    italic = false;
                    left -= 1;
                } else if !italic && can_open && after >= 1 {
                    out.push_str("<em>");
                    italic = true;
                    left -= 1;
                } else {
                    out.push(c as char);
                    left -= 1;
                }
            }
            i += n;
            continue;
        }
        let c = rest.chars().next().unwrap_or(' ');
        out.push(c);
        i += c.len_utf8();
    }
    let open = strike || bold || italic;
    if strike {
        out.push_str("</del>");
    }
    if bold {
        out.push_str("</strong>");
    }
    if italic {
        out.push_str("</em>");
    }
    (out, open)
}

/// Latin letters with a mark, like `eacute` (é) or `Ouml` (Ö): pack pages
/// write "Pok&eacute;mon".
fn accented(ent: &str) -> Option<char> {
    const MARKS: [(&str, &str, &str); 7] = [
        ("acute", "aeiouyAEIOUY", "áéíóúýÁÉÍÓÚÝ"),
        ("grave", "aeiouAEIOU", "àèìòùÀÈÌÒÙ"),
        ("circ", "aeiouAEIOU", "âêîôûÂÊÎÔÛ"),
        ("uml", "aeiouyAEIOU", "äëïöüÿÄËÏÖÜ"),
        ("tilde", "anoANO", "ãñõÃÑÕ"),
        ("cedil", "cC", "çÇ"),
        ("ring", "aA", "åÅ"),
    ];
    let mut cs = ent.chars();
    let letter = cs.next()?;
    let mark = cs.as_str();
    let (_, from, to) = MARKS.iter().find(|(m, _, _)| *m == mark)?;
    let i = from.chars().position(|c| c == letter)?;
    to.chars().nth(i)
}

/// The rest of the HTML 4 entities (`&laquo;`, `&hearts;`, `&scaron;`, Greek
/// letters, arrows, math) and the few HTML 5 ones pages use (`&check;`).
fn named(ent: &str) -> Option<char> {
    const LATIN1: [&str; 96] = [
        "nbsp", "iexcl", "cent", "pound", "curren", "yen", "brvbar", "sect", "uml", "copy", "ordf", "laquo", "not", "shy",
        "reg", "macr", "deg", "plusmn", "sup2", "sup3", "acute", "micro", "para", "middot", "cedil", "sup1", "ordm", "raquo",
        "frac14", "frac12", "frac34", "iquest", "Agrave", "Aacute", "Acirc", "Atilde", "Auml", "Aring", "AElig", "Ccedil",
        "Egrave", "Eacute", "Ecirc", "Euml", "Igrave", "Iacute", "Icirc", "Iuml", "ETH", "Ntilde", "Ograve", "Oacute", "Ocirc",
        "Otilde", "Ouml", "times", "Oslash", "Ugrave", "Uacute", "Ucirc", "Uuml", "Yacute", "THORN", "szlig", "agrave",
        "aacute", "acirc", "atilde", "auml", "aring", "aelig", "ccedil", "egrave", "eacute", "ecirc", "euml", "igrave",
        "iacute", "icirc", "iuml", "eth", "ntilde", "ograve", "oacute", "ocirc", "otilde", "ouml", "divide", "oslash",
        "ugrave", "uacute", "ucirc", "uuml", "yacute", "thorn", "yuml",
    ];
    const GREEK_UPPER: [&str; 24] = [
        "Alpha", "Beta", "Gamma", "Delta", "Epsilon", "Zeta", "Eta", "Theta", "Iota", "Kappa", "Lambda", "Mu", "Nu", "Xi",
        "Omicron", "Pi", "Rho", "Sigma", "Tau", "Upsilon", "Phi", "Chi", "Psi", "Omega",
    ];
    const GREEK_LOWER: [&str; 25] = [
        "alpha", "beta", "gamma", "delta", "epsilon", "zeta", "eta", "theta", "iota", "kappa", "lambda", "mu", "nu", "xi",
        "omicron", "pi", "rho", "sigmaf", "sigma", "tau", "upsilon", "phi", "chi", "psi", "omega",
    ];
    const OTHER: [(&str, u32); 115] = [
        ("OElig", 338), ("oelig", 339), ("Scaron", 352), ("scaron", 353), ("Yuml", 376), ("fnof", 402), ("circ", 710),
        ("tilde", 732), ("zwnj", 0x200C), ("zwj", 0x200D), ("lrm", 0x200E), ("rlm", 0x200F), ("sbquo", 0x201A),
        ("bdquo", 0x201E), ("dagger", 0x2020), ("Dagger", 0x2021), ("permil", 0x2030), ("lsaquo", 0x2039),
        ("rsaquo", 0x203A), ("euro", 0x20AC), ("prime", 0x2032), ("Prime", 0x2033), ("oline", 0x203E), ("frasl", 0x2044),
        ("image", 0x2111), ("weierp", 0x2118), ("real", 0x211C), ("alefsym", 0x2135), ("uarr", 0x2191), ("darr", 0x2193),
        ("harr", 0x2194), ("crarr", 0x21B5), ("lArr", 0x21D0), ("uArr", 0x21D1), ("rArr", 0x21D2), ("dArr", 0x21D3),
        ("hArr", 0x21D4), ("forall", 0x2200), ("part", 0x2202), ("exist", 0x2203), ("empty", 0x2205), ("nabla", 0x2207),
        ("isin", 0x2208), ("notin", 0x2209), ("ni", 0x220B), ("prod", 0x220F), ("sum", 0x2211), ("minus", 0x2212),
        ("lowast", 0x2217), ("radic", 0x221A), ("prop", 0x221D), ("infin", 0x221E), ("ang", 0x2220), ("and", 0x2227),
        ("or", 0x2228), ("cap", 0x2229), ("cup", 0x222A), ("int", 0x222B), ("there4", 0x2234), ("sim", 0x223C),
        ("cong", 0x2245), ("asymp", 0x2248), ("ne", 0x2260), ("equiv", 0x2261), ("le", 0x2264), ("ge", 0x2265),
        ("sub", 0x2282), ("sup", 0x2283), ("nsub", 0x2284), ("sube", 0x2286), ("supe", 0x2287), ("oplus", 0x2295),
        ("otimes", 0x2297), ("perp", 0x22A5), ("sdot", 0x22C5), ("lceil", 0x2308), ("rceil", 0x2309), ("lfloor", 0x230A),
        ("rfloor", 0x230B), ("lang", 0x27E8), ("rang", 0x27E9), ("loz", 0x25CA), ("spades", 0x2660), ("clubs", 0x2663),
        ("hearts", 0x2665), ("diams", 0x2666), ("thetasym", 0x3D1), ("upsih", 0x3D2), ("piv", 0x3D6), ("hyphen", 0x2010),
        ("check", 0x2713), ("cross", 0x2717), ("star", 0x2606), ("starf", 0x2605), ("phone", 0x260E), ("female", 0x2640),
        ("male", 0x2642), ("sung", 0x266A), ("flat", 0x266D), ("sharp", 0x266F), ("excl", 0x21), ("num", 0x23),
        ("dollar", 0x24), ("percnt", 0x25), ("lpar", 0x28), ("rpar", 0x29), ("ast", 0x2A), ("plus", 0x2B),
        ("comma", 0x2C), ("period", 0x2E), ("sol", 0x2F), ("colon", 0x3A), ("semi", 0x3B), ("equals", 0x3D),
        ("quest", 0x3F),
    ];
    if let Some(i) = LATIN1.iter().position(|n| *n == ent) {
        return char::from_u32(160 + i as u32);
    }
    if let Some(i) = GREEK_UPPER.iter().position(|n| *n == ent) {
        // The capital letters skip one code point (there is no capital final sigma).
        return char::from_u32(913 + i as u32 + u32::from(i >= 17));
    }
    if let Some(i) = GREEK_LOWER.iter().position(|n| *n == ent) {
        return char::from_u32(945 + i as u32);
    }
    if let Some((_, c)) = OTHER.iter().find(|(n, _)| *n == ent) {
        return char::from_u32(*c);
    }
    match ent {
        "lbrack" | "lsqb" => Some('['),
        "rbrack" | "rsqb" => Some(']'),
        "lbrace" | "lcub" => Some('{'),
        "rbrace" | "rcub" => Some('}'),
        "lowbar" => Some('_'),
        "bsol" => Some('\\'),
        "verbar" | "vert" => Some('|'),
        "commat" => Some('@'),
        "Tab" => Some('\t'),
        _ => None,
    }
}

pub fn decode_entities(s: &str) -> String {
    if !s.contains('&') {
        return s.to_string();
    }
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(i) = rest.find('&') {
        out.push_str(&rest[..i]);
        rest = &rest[i..];
        // By byte: ten bytes can end inside a character ("&️"…).
        let Some(end) = rest.as_bytes()[..rest.len().min(10)].iter().position(|&b| b == b';') else {
            out.push('&');
            rest = &rest[1..];
            continue;
        };
        let ent = &rest[1..end];
        let ch = match ent {
            "amp" => Some('&'),
            "lt" => Some('<'),
            "gt" => Some('>'),
            "quot" => Some('"'),
            "apos" | "#39" => Some('\''),
            // Spacing entities pages use to pad cells and space badges
            // apart; unknown, they stayed as text and made a "spacer" cell
            // or a badge row look like it held words.
            "nbsp" | "ensp" | "emsp" | "thinsp" | "hairsp" | "numsp" | "puncsp" | "emsp13" | "emsp14" => Some(' '),
            "rsquo" | "lsquo" => Some('\''),
            "ldquo" | "rdquo" => Some('"'),
            "mdash" => Some('—'),
            "ndash" => Some('–'),
            "hellip" => Some('…'),
            "middot" => Some('·'),
            "bull" => Some('•'),
            "copy" => Some('©'),
            "trade" => Some('™'),
            "rarr" => Some('→'),
            "larr" => Some('←'),
            "deg" => Some('°'),
            "times" => Some('×'),
            "szlig" => Some('ß'),
            _ if accented(ent).is_some() => accented(ent),
            _ if named(ent).is_some() => named(ent),
            _ if ent.starts_with("#x") => u32::from_str_radix(&ent[2..], 16)
                .ok()
                .and_then(char::from_u32),
            _ if ent.starts_with('#') => ent[1..].parse().ok().and_then(char::from_u32),
            _ => None,
        };
        match ch {
            Some(c) => {
                out.push(c);
                rest = &rest[end + 1..];
            }
            None => {
                out.push('&');
                rest = &rest[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

/// One image of a [`Segment::Badges`] row.
#[derive(Clone, Debug, PartialEq)]
pub struct Badge {
    /// The key it is cached under ([`Span::image_key`]).
    pub key: String,
    /// The full image's URL.
    pub url: String,
    pub link: Option<String>,
    pub alt: String,
    /// The width the page gave it, in pixels.
    pub width: Option<u32>,
    /// The height the page gave it, in pixels.
    pub height: Option<u32>,
}

/// A piece of a description: Markdown, a paragraph made only of images
/// (badge rows), which Markdown views stack instead of lining up, or a video.
#[derive(Clone, Debug, PartialEq)]
pub enum Segment {
    Markdown(String),
    Badges(Vec<Badge>),
    /// A table whose cells hold only images (a screenshot grid): rows of
    /// cells of images. The view shares the width between the cells and
    /// scales each image to its cell, wrapping when they would get tiny.
    Grid(Vec<Vec<Vec<Badge>>>),
    Video(Video),
}

/// The images of one table cell when it holds nothing else but whitespace.
fn image_cell(spans: &[Span]) -> Option<Vec<Badge>> {
    let mut out = Vec::new();
    for s in spans {
        match &s.image {
            Some(url) => out.push(Badge {
                key: s.image_key()?,
                url: url.clone(),
                link: s.link.clone(),
                alt: s.text.clone(),
                width: s.width,
                height: s.height,
            }),
            None if s.text.trim().is_empty() => {}
            None => return None,
        }
    }
    Some(out)
}

/// The cells of a table row made only of images (empty cells allowed, at
/// least one image). Empty cells are dropped: pages pad a row with blank
/// "spacer" cells (`<td>&emsp;</td>`) that would otherwise count as columns.
fn image_row(b: &Block) -> Option<Vec<Vec<Badge>>> {
    let Kind::Row(cells) = &b.kind else { return None };
    let row: Vec<Vec<Badge>> = cells.iter().map(|c| image_cell(c)).collect::<Option<_>>()?;
    let row: Vec<Vec<Badge>> = row.into_iter().filter(|c| !c.is_empty()).collect();
    (!row.is_empty()).then_some(row)
}

/// The badges of a paragraph holding two or more images and nothing else
/// but whitespace, or one image the page sized by its height only (a
/// Markdown view can't size it that way).
fn badge_row(b: &Block) -> Option<Vec<Badge>> {
    if b.kind != Kind::Para {
        return None;
    }
    let mut out = Vec::new();
    for s in &b.spans {
        match &s.image {
            Some(url) => out.push(Badge {
                key: s.image_key()?,
                url: url.clone(),
                link: s.link.clone(),
                alt: s.text.clone(),
                width: s.width,
                height: s.height,
            }),
            None if s.text.trim().is_empty() => {}
            None => return None,
        }
    }
    let by_height = matches!(out.as_slice(), [b] if b.width.is_none() && b.height.is_some());
    (out.len() >= 2 || by_height).then_some(out)
}

/// A badge's size scaled down to at most `max_w` wide, keeping its shape;
/// never scaled up.
pub fn fit_badge(w: f32, h: f32, max_w: f32) -> (f32, f32) {
    if w > max_w && w > 0. {
        (max_w, (h * max_w / w).max(1.))
    } else {
        (w, h)
    }
}

/// Blocks as [`Segment`]s: rows of badges and videos on their own,
/// everything between them as [`to_markdown`] makes it.
pub fn to_segments(blocks: &[Block]) -> Vec<Segment> {
    let mut out = Vec::new();
    let mut start = 0;
    let flush = |out: &mut Vec<Segment>, run: &[Block]| {
        let md = to_markdown(run);
        if !md.is_empty() {
            out.push(Segment::Markdown(md));
        }
    };
    let mut i = 0;
    while i < blocks.len() {
        let b = &blocks[i];
        let (seg, used) = match &b.kind {
            Kind::Video(v) => (Some(Segment::Video(v.clone())), 1),
            Kind::Row(_) => {
                // Consecutive rows of images are one grid.
                let rows: Vec<Vec<Vec<Badge>>> = blocks[i..].iter().map_while(image_row).collect();
                let n = rows.len();
                (Some(Segment::Grid(rows)).filter(|_| n > 0), n.max(1))
            }
            _ => (badge_row(b).map(Segment::Badges), 1),
        };
        if let Some(seg) = seg {
            flush(&mut out, &blocks[start..i]);
            out.push(seg);
            start = i + used;
        }
        i += used;
    }
    flush(&mut out, &blocks[start..]);
    out
}

/// `text` split into runs of plain text and bare `http(s)://` URLs (true).
/// A URL ends at whitespace; trailing punctuation, and a `)` it didn't open,
/// stay text.
pub fn bare_urls(text: &str) -> Vec<(&str, bool)> {
    let mut out = Vec::new();
    let mut rest = text;
    while let Some(start) = rest.find("http://").into_iter().chain(rest.find("https://")).min() {
        let tail = &rest[start..];
        let mut end = tail.find(|c: char| c.is_whitespace() || c == '<' || c == '"').unwrap_or(tail.len());
        loop {
            let u = &tail[..end];
            let trim = match u.chars().last() {
                Some('.' | ',' | ';' | ':' | '!' | '?' | '\'' | '*') => true,
                Some(')') => u.matches('(').count() < u.matches(')').count(),
                _ => false,
            };
            if !trim {
                break;
            }
            end -= 1;
        }
        let scheme = if tail.starts_with("https://") { 8 } else { 7 };
        if end <= scheme {
            out.push((&rest[..start + scheme], false));
            rest = &rest[start + scheme..];
            continue;
        }
        if start > 0 {
            out.push((&rest[..start], false));
        }
        out.push((&tail[..end], true));
        rest = &tail[end..];
    }
    if !rest.is_empty() {
        out.push((rest, false));
    }
    out
}

/// Words that mark a pack author's advice worth seeing before updating.
const ADVICE: [&str; 7] = [
    "fresh install",
    "backup",
    "back up",
    "new world",
    "world reset",
    "reset your world",
    "not compatible with existing worlds",
];

/// Lines of changelogs (as Markdown) with advice on how to update (a fresh
/// install, backing up worlds), as plain text, at most four. Hopper
/// desktop and the web panel show them above the pack's changelog.
pub fn advice<'a>(changelogs: impl IntoIterator<Item = &'a str>) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for md in changelogs {
        for line in md.lines() {
            let t = plain_line(line);
            let low = t.to_lowercase();
            if t.is_empty() || t.len() > 220 || !ADVICE.iter().any(|w| low.contains(w)) {
                continue;
            }
            // The same advice again, or inside a longer line: once.
            if let Some(i) = out.iter().position(|o| {
                let o = o.to_lowercase();
                low.contains(&o) || o.contains(&low)
            }) {
                if t.len() < out[i].len() {
                    out[i] = t;
                }
                continue;
            }
            out.push(t);
            if out.len() == 4 {
                return out;
            }
        }
    }
    out
}

/// A markdown line as plain text: marks out, "[x](url)" read as "x".
fn plain_line(line: &str) -> String {
    let mut t = String::new();
    let mut depth = 0usize;
    let mut prev = ' ';
    for c in line.chars() {
        if depth > 0 {
            match c {
                '(' => depth += 1,
                ')' => depth -= 1,
                _ => {}
            }
        } else if c == '(' && prev == ']' {
            depth = 1;
        } else if !matches!(c, '*' | '_' | '#' | '>' | '[' | ']' | '`' | '\\') {
            t.push(c);
        }
        prev = c;
    }
    t.split_whitespace().collect::<Vec<_>>().join(" ").trim_start_matches(['-', '•', ' ']).trim().to_string()
}

/// Blocks as Markdown, for UIs that render Markdown themselves. An image
/// without a link of its own links to itself, so a click can open it.
pub fn to_markdown(blocks: &[Block]) -> String {
    fn escape(t: &str) -> String {
        let mut out = String::with_capacity(t.len());
        for (i, c) in t.char_indices() {
            // `&amp;` typed as text is those five characters, not an `&`.
            let entity = c == '&' && {
                let r = &t[i + 1..];
                r.find(';').is_some_and(|e| (1..=32).contains(&e) && r[..e].chars().all(|c| c.is_ascii_alphanumeric() || c == '#'))
            };
            if entity || matches!(c, '\\' | '*' | '_' | '`' | '[' | ']' | '#' | '<' | '>' | '|' | '~') {
                out.push('\\');
            }
            out.push(c);
        }
        out
    }
    fn url(u: &str) -> String {
        format!("<{}>", u.replace('>', "%3E"))
    }
    /// A link or a picture, complete with its own markers.
    fn solid(s: &Span) -> String {
        if let Some(img) = &s.image {
            let alt: String = s.text.chars().filter(|c| !matches!(c, '[' | ']' | '\n')).collect();
            let t = format!("![{alt}]({})", url(&s.image_key().unwrap_or_default()));
            let link = s.link.as_deref().unwrap_or(img);
            return format!("[{t}]({})", url(link));
        }
        let text = s.text.replace('\n', " ");
        if text.trim().is_empty() {
            return text;
        }
        // Markers must hug the text, so spaces move outside them.
        let (lead, rest) = text.split_at(text.len() - text.trim_start().len());
        let (core, trail) = rest.split_at(rest.trim_end().len());
        let mut t = if s.code { format!("`{}`", core.replace('`', "'")) } else { escape(core) };
        if s.strike && !s.code {
            t = format!("~~{t}~~");
        }
        if s.italic {
            t = format!("*{t}*");
        }
        if s.bold {
            t = format!("**{t}**");
        }
        match &s.link {
            Some(u) => format!("{lead}[{t}]({}){trail}", url(u)),
            None => format!("{lead}{t}{trail}"),
        }
    }
    /// Text without a link of its own, ready for the markers around it.
    struct Atom {
        text: String,
        bold: bool,
        italic: bool,
        strike: bool,
        code: bool,
    }
    fn atom(s: &Span) -> Atom {
        let text = s.text.replace('\n', " ");
        let text = if s.code {
            let (lead, rest) = text.split_at(text.len() - text.trim_start().len());
            let (core, trail) = rest.split_at(rest.trim_end().len());
            if core.is_empty() { text.clone() } else { format!("{lead}`{}`{trail}", core.replace('`', "'")) }
        } else {
            // A bare URL becomes a link of its own; escaped, its `#` or `_`
            // would end up in the address.
            bare_urls(&text)
                .into_iter()
                .map(|(part, is_url)| match is_url {
                    true => format!("[{}]({})", escape(part), url(part)),
                    false => escape(part),
                })
                .collect()
        };
        Atom { text, bold: s.bold, italic: s.italic, strike: s.strike && !s.code, code: s.code }
    }
    /// Markers (`**`, `*`, `~~`) around the runs of `atoms` that share a style,
    /// one style after the other as `order` lists them (indexes into bold,
    /// italic, strike); spaces stay outside them.
    fn wrap(atoms: &[Atom], order: &[usize], level: usize) -> String {
        let Some(&which) = order.get(level) else {
            return atoms.iter().map(|a| a.text.as_str()).collect();
        };
        let flag = |a: &Atom| [a.bold, a.italic, a.strike][which];
        let mark = ["**", "*", "~~"][which];
        let mut out = String::new();
        let mut i = 0;
        while i < atoms.len() {
            let on = flag(&atoms[i]);
            let n = atoms[i..].iter().take_while(|a| flag(a) == on).count();
            let inner = wrap(&atoms[i..i + n], order, level + 1);
            if on && !inner.trim().is_empty() {
                let (lead, rest) = inner.split_at(inner.len() - inner.trim_start().len());
                let (core, trail) = rest.split_at(rest.trim_end().len());
                out.push_str(&format!("{lead}{mark}{core}{mark}{trail}"));
            } else {
                out.push_str(&inner);
            }
            i += n;
        }
        out
    }
    /// How many pairs of markers [`wrap`] would write in this order.
    fn pairs(atoms: &[Atom], order: &[usize], level: usize) -> usize {
        let Some(&which) = order.get(level) else { return 0 };
        let flag = |a: &Atom| [a.bold, a.italic, a.strike][which];
        let mut total = 0;
        let mut i = 0;
        while i < atoms.len() {
            let on = flag(&atoms[i]);
            let n = atoms[i..].iter().take_while(|a| flag(a) == on).count();
            total += usize::from(on) + pairs(&atoms[i..i + n], order, level + 1);
            i += n;
        }
        total
    }
    /// The nesting with the fewest markers: a sentence in italics with a bold
    /// phrase at its end is one italic pair around one bold pair, not two
    /// italic pairs and a bold one pressed together (`****`).
    fn styled(atoms: &[Atom]) -> String {
        let (bold_first, italic_first) = ([0, 1, 2], [1, 0, 2]);
        let order = if pairs(atoms, &italic_first, 0) < pairs(atoms, &bold_first, 0) { italic_first } else { bold_first };
        wrap(atoms, &order, 0)
    }
    /// A marker next to punctuation only works when a space or more
    /// punctuation is on the other side (`**:**` after a letter shows as
    /// typed), so punctuation at the edge of a styled run moves out of it.
    fn free_edges(atoms: Vec<Atom>, before: Option<char>, after: Option<char>) -> Vec<Atom> {
        let punct = |c: char| c.is_ascii_punctuation() || (!c.is_alphanumeric() && !c.is_whitespace());
        let word = |c: Option<char>| c.is_some_and(|c| c.is_alphanumeric());
        let mut out: Vec<Atom> = Vec::with_capacity(atoms.len());
        let n = atoms.len();
        let firsts: Vec<Option<char>> = atoms.iter().map(|a| a.text.chars().next()).collect();
        for (k, mut a) in atoms.into_iter().enumerate() {
            let styled = (a.bold || a.italic || a.strike) && !a.code;
            if styled {
                let prev = out.last().and_then(|p| p.text.chars().next_back()).or(before);
                let lead = a.text.chars().take_while(|&c| punct(c)).count();
                if word(prev) && lead > 0 {
                    let cut = a.text.char_indices().nth(lead).map_or(a.text.len(), |(i, _)| i);
                    let head = Atom { text: a.text[..cut].to_string(), bold: false, italic: false, strike: false, code: false };
                    a.text.drain(..cut);
                    out.push(head);
                }
                let next = if k + 1 < n { firsts[k + 1] } else { after };
                let trail = a.text.chars().rev().take_while(|&c| punct(c)).count();
                if word(next) && trail > 0 && !a.text.is_empty() {
                    let cut = a.text.char_indices().rev().nth(trail - 1).map_or(0, |(i, _)| i);
                    let tail = Atom { text: a.text[cut..].to_string(), bold: false, italic: false, strike: false, code: false };
                    a.text.truncate(cut);
                    out.push(a);
                    out.push(tail);
                    continue;
                }
            }
            out.push(a);
        }
        out
    }
    fn line(spans: &[Span]) -> String {
        // Runs of text without a link or picture are styled together, so
        // neighbours with the same style share one pair of markers.
        let mut out = String::new();
        let mut run: Vec<Atom> = Vec::new();
        let mut push = |out: &mut String, piece: &str| {
            // `!` before a link would make it a picture.
            if piece.starts_with('[') && out.ends_with('!') && !out.ends_with("\\!") {
                out.pop();
                out.push_str("\\!");
            }
            out.push_str(piece);
        };
        let flush = |out: &mut String, run: &mut Vec<Atom>, after: Option<char>, push: &mut dyn FnMut(&mut String, &str)| {
            if run.is_empty() {
                return;
            }
            let mut atoms = std::mem::take(run);
            // A space between two bold (or italic, struck) words is bold too,
            // so they share one pair of markers.
            for i in 1..atoms.len().saturating_sub(1) {
                if atoms[i].text.trim().is_empty() && !atoms[i].code {
                    let (b, it, st) = (atoms[i - 1].bold && atoms[i + 1].bold, atoms[i - 1].italic && atoms[i + 1].italic, atoms[i - 1].strike && atoms[i + 1].strike);
                    atoms[i].bold |= b;
                    atoms[i].italic |= it;
                    atoms[i].strike |= st;
                }
            }
            let atoms = free_edges(atoms, out.chars().next_back(), after);
            push(out, &styled(&atoms));
        };
        for (i, s) in spans.iter().enumerate() {
            if s.image.is_some() || s.link.is_some() {
                let piece = solid(s);
                flush(&mut out, &mut run, piece.chars().next(), &mut push);
                push(&mut out, &piece);
            } else {
                run.push(atom(s));
            }
            let _ = i;
        }
        flush(&mut out, &mut run, None, &mut push);
        out.trim().to_string()
    }
    let mut out = String::new();
    let mut table_cols: Option<usize> = None;
    for b in blocks {
        if !matches!(b.kind, Kind::Row(_)) && table_cols.take().is_some() {
            out.push('\n');
        }
        match &b.kind {
            Kind::Rule => out.push_str("---\n\n"),
            Kind::Video(v) => {
                // The poster linking to the video, then a link that says so.
                if out.ends_with('\n') && !out.ends_with("\n\n") {
                    out.push('\n');
                }
                if let Some(t) = &v.thumb {
                    out.push_str(&format!("[![Video]({})]({})\n\n", url(t), url(&v.url)));
                }
                let label = match v.site() {
                    "video" => "▶ Watch the video".to_string(),
                    s => format!("▶ Watch on {s}"),
                };
                out.push_str(&format!("[{label}]({})\n\n", url(&v.url)));
            }
            Kind::Heading(level) => {
                if out.ends_with('\n') && !out.ends_with("\n\n") {
                    out.push('\n');
                }
                out.push_str(&"#".repeat((*level).clamp(1, 6) as usize));
                out.push(' ');
                out.push_str(&line(&b.spans));
                out.push_str("\n\n");
            }
            Kind::Bullet(depth) => {
                out.push_str(&"  ".repeat(*depth as usize));
                out.push_str("- ");
                out.push_str(&line(&b.spans));
                out.push('\n');
            }
            Kind::Numbered(depth) => {
                out.push_str(&"   ".repeat(*depth as usize));
                out.push_str("1. ");
                out.push_str(&line(&b.spans));
                out.push('\n');
            }
            Kind::Code => {
                if out.ends_with('\n') && !out.ends_with("\n\n") {
                    out.push('\n');
                }
                let text: String = b.spans.iter().map(|s| s.text.as_str()).collect();
                out.push_str("```\n");
                out.push_str(text.trim_matches('\n').replace("```", "'''").as_str());
                out.push_str("\n```\n\n");
            }
            Kind::Row(cells) => {
                let first = table_cols.is_none();
                if first && out.ends_with('\n') && !out.ends_with("\n\n") {
                    out.push('\n');
                }
                let n = *table_cols.get_or_insert(cells.len().max(1));
                let mut row: Vec<String> = cells.iter().map(|c| line(c)).collect();
                row.resize(n.max(row.len()), String::new());
                out.push_str("| ");
                out.push_str(&row.join(" | "));
                out.push_str(" |\n");
                if first {
                    out.push('|');
                    out.push_str(&" --- |".repeat(n));
                    out.push('\n');
                }
            }
            Kind::Para => {
                // A paragraph after a list needs a blank line first.
                if out.ends_with('\n') && !out.ends_with("\n\n") {
                    out.push('\n');
                }
                out.push_str(&line(&b.spans));
                out.push_str("\n\n");
            }
        }
    }
    out.trim_end().to_string()
}

/// Marks a link wrapped around a picture with the picture's address, as a
/// fragment of the link: a Markdown view says only which link was clicked.
const PICTURE_MARK: &str = "#hopper-picture=";

/// `link` marked as the one around `picture` (see [`split_picture`]).
pub fn mark_link(link: &str, picture: &str) -> String {
    format!("{link}{PICTURE_MARK}{picture}")
}

/// A clicked link as the page wrote it, and the picture it is around.
pub fn split_picture(link: &str) -> (&str, Option<&str>) {
    match link.split_once(PICTURE_MARK) {
        Some((link, picture)) => (link, Some(picture)),
        None => (link, None),
    }
}

/// [`to_markdown`]'s text with every picture's link marked ([`mark_link`]).
pub fn mark_pictures(md: &str) -> String {
    let mut out = String::with_capacity(md.len());
    let mut rest = md;
    while let Some(start) = rest.find("[![") {
        let after = &rest[start + 3..];
        // `[![alt](<key>)](<link>)`: the alt has no brackets, and neither
        // address a `>`.
        let found = after.find(']').filter(|i| after[*i..].starts_with("](<")).and_then(|alt| {
            let key = &after[alt + 3..];
            let key = &key[..key.find('>')?];
            let link = alt + 3 + key.len();
            let link = after[link..].strip_prefix(">)](<").map(|l| (link + 5, l))?;
            Some((key, link.0 + link.1.find(">)")?))
        });
        let Some((key, end)) = found else {
            out.push_str(&rest[..start + 3]);
            rest = after;
            continue;
        };
        out.push_str(&rest[..start + 3 + end]);
        out.push_str(PICTURE_MARK);
        out.push_str(crate::imgcache::split_width(key).0);
        rest = &after[end..];
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_pictures_link_says_which_picture_it_is_around() {
        let md = super::to_markdown(&super::parse(
            "<p>A <a href=\"https://d/x#top\"><img src=\"https://x/1.png\" width=\"40\" alt=\"one\"></a> and <img src=\"https://x/2.png\" width=\"40\"> and <a href=\"https://d\">text</a>.</p>",
        ));
        let marked = super::mark_pictures(&md);
        assert!(marked.contains("](<https://d/x#top#hopper-picture=https://x/1.png>)"), "{marked}");
        assert!(marked.contains("](<https://x/2.png#hopper-picture=https://x/2.png>)"), "{marked}");
        assert!(marked.contains("[text](<https://d>)"), "a text link is left alone: {marked}");
        assert_eq!(super::split_picture("https://d/x#top#hopper-picture=https://x/1.png"), ("https://d/x#top", Some("https://x/1.png")));
        assert_eq!(super::split_picture("https://d/x#top"), ("https://d/x#top", None));
        // Anything else that looks a bit like one is left as it is.
        for md in ["[![", "[![a](x)](y)", "[![a](<k>) text"] {
            assert_eq!(super::mark_pictures(md), md);
        }
    }

    #[test]
    fn badge_rows_become_their_own_segments() {
        let blocks = parse(
            "<p>Intro</p><p><a href=\"https://a\"><img src=\"https://x/1.png\" width=\"156\"></a>              <img src=\"https://x/2.png\"></p><p><img src=\"https://x/3.png\"></p><p>End</p>",
        );
        let segs = super::to_segments(&blocks);
        assert_eq!(segs.len(), 3, "{segs:?}");
        assert!(matches!(&segs[0], super::Segment::Markdown(m) if m == "Intro"));
        let super::Segment::Badges(b) = &segs[1] else { panic!("{segs:?}") };
        assert_eq!(b.len(), 2);
        assert_eq!(b[0].key, "https://x/1.png#w=156");
        assert_eq!(b[0].url, "https://x/1.png");
        assert_eq!(b[0].link.as_deref(), Some("https://a"));
        assert_eq!(b[1].link, None);
        // A lone image stays in the Markdown.
        assert!(matches!(&segs[2], super::Segment::Markdown(m) if m.contains("3.png") && m.contains("End")));
    }

    /// Automobility (CurseForge): the text sits between two floated 7%
    /// columns of stacked border strips. The strips are decoration; flattened
    /// they were a wall of tall images beside the text.
    #[test]
    fn floated_side_columns_of_border_strips_are_dropped() {
        let html = "<div><div style=\"float:left;width:7%\"><img src=\"https://x/b.png\" width=\"56\" height=\"230\" style=\"display:block;width:100%;object-fit:fill\"><img src=\"https://x/b.png\" width=\"56\" height=\"230\"></div><div style=\"float:left;width:86%\"><p>About</p><img src=\"https://x/hero.png\" width=\"900\"></div><div style=\"float:left;width:7%\"><img src=\"https://x/b.png\" width=\"56\" height=\"230\"></div></div><p>After</p>";
        let imgs = images(&parse(html));
        assert_eq!(imgs.len(), 1, "{imgs:?}");
        assert!(imgs[0].contains("hero.png"));
        assert!(!is_side_column("float:left;width:50%"));
        assert!(is_side_column("float: right; width: 7%"));
        assert!(!is_side_column("width:7%"));
    }

    /// Trimmed from Snappy Blocks' description: a 2x2 table of screenshots.
    #[test]
    fn link_icon_table_is_one_grid_of_small_unsized_images() {
        // Disrobe Sounds: an avatar and six pixel-art link icons, none with
        // a size, in a table of flex divs. The view shows them at their own
        // size, side by side; the parse must keep them apart from the text.
        let html = include_str!("richtext_fixtures/disrobe-sounds.html");
        let segs = to_segments(&parse(html));
        let Some(Segment::Grid(rows)) = segs.first() else { panic!("{:?}", segs.first()) };
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0][0].len(), 1, "the avatar is its own cell");
        let icons = &rows[0][1];
        assert_eq!(icons.len(), 6);
        assert!(icons.iter().all(|b| b.width.is_none() && b.height.is_none() && b.link.is_some()));
        assert!(icons[0].link.as_deref().unwrap().contains("github.com"));
        // The banner below keeps its page-given "100%" (no pixel width), so
        // the view treats it as a hero.
        assert!(segs.iter().skip(1).any(|s| matches!(s, Segment::Markdown(m) if m.contains("banner.png"))));
    }

    /// Enchantment Switch (CurseForge): a table of linked 410x115 banners,
    /// two per row with an `&emsp;` spacer cell between them, and rows of
    /// `&nbsp;` cells (or no cells at all) between the rows of banners.
    /// All of it is one grid of two columns; none of it may fall back to a
    /// Markdown table, which shows the images as tiny icons.
    #[test]
    fn spaced_banner_table_is_one_two_column_grid() {
        let html = include_str!("richtext_fixtures/descriptions/cf-enchantment-switch.html");
        let segs = to_segments(&parse(html));
        let grids: Vec<&Vec<Vec<Vec<Badge>>>> =
            segs.iter().filter_map(|s| if let Segment::Grid(g) = s { Some(g) } else { None }).collect();
        assert_eq!(grids.len(), 1, "{segs:?}");
        let rows = grids[0];
        assert_eq!(rows.len(), 5, "a banner row per two mods, no spacer rows");
        for row in rows {
            assert_eq!(row.len(), 2, "two banners, no phantom spacer column: {row:?}");
            for cell in row {
                let [b] = cell.as_slice() else { panic!("one banner a cell: {cell:?}") };
                assert_eq!((b.width, b.height), (Some(410), Some(115)));
                assert!(b.link.as_deref().is_some_and(|l| l.starts_with("https://www.curseforge.com/minecraft/mc-mods/")));
                assert!(b.url.ends_with("/banner.png"));
            }
        }
        assert!(rows[0][0][0].link.as_deref().unwrap().ends_with("/pick-up-notifier"));
        assert!(rows[0][1][0].link.as_deref().unwrap().ends_with("/ender-zoology"));
        // No table is left behind for the Markdown view to squash.
        let md: String =
            segs.iter().filter_map(|s| if let Segment::Markdown(m) = s { Some(m.as_str()) } else { None }).collect();
        assert!(!md.contains("pick-up-notifier") && !md.contains("leaves-be-gone") && !md.contains('|'), "{md}");
    }

    /// However a page pads an image table (blank cells, blank rows, space
    /// entities, paragraphs inside cells) the images stay one grid with only
    /// the cells that hold images.
    #[test]
    fn padded_image_tables_have_no_phantom_columns() {
        let a = r#"<a href="https://x/a"><img src="https://x/a.png" width="300" height="80"></a>"#;
        let b = r#"<img src="https://x/b.png" width="300" height="80">"#;
        let html = format!(
            r#"<table><tr><td><p>{a}</p></td><td></td><td> </td><td width="20">&ensp;</td><td><div>{b}</div></td><td>&#8195;</td></tr>
<tr><td colspan="6">&nbsp;</td></tr><tr></tr>
<tr><td>{b}</td><td>&thinsp;</td><td>{a}</td></tr></table>"#
        );
        let segs = to_segments(&parse(&html));
        let [Segment::Grid(rows)] = segs.as_slice() else { panic!("{segs:?}") };
        assert_eq!(rows.len(), 2, "{rows:?}");
        assert!(rows.iter().all(|r| r.len() == 2 && r.iter().all(|c| c.len() == 1)), "{rows:?}");
        assert_eq!(rows[0][0][0].link.as_deref(), Some("https://x/a"), "the link on the image stays");
        assert_eq!((rows[0][1][0].width, rows[0][1][0].height), (Some(300), Some(80)));
    }

    /// Pages pad with any of the space entities, not just `&nbsp;`.
    #[test]
    fn space_entities_are_blank() {
        for ent in ["nbsp", "ensp", "emsp", "thinsp", "#8195", "#x2003"] {
            assert!(decode_entities(&format!("&{ent};")).trim().is_empty(), "{ent}");
        }
        // Badges spaced apart with them are still one badge row.
        let html = r#"<p><a href="https://x/a"><img src="https://x/a.png" width="50" height="20"></a>&emsp;<img src="https://x/b.png" width="50" height="20">&ensp;&thinsp;</p>"#;
        let segs = to_segments(&parse(html));
        assert!(matches!(segs.as_slice(), [Segment::Badges(b)] if b.len() == 2), "{segs:?}");
    }

    #[test]
    fn image_table_is_one_grid() {
        let html = r#"<p>Intro</p><table><tbody>
<tr><td><img src="https://media.forgecdn.net/a.png" alt="a"></td><td><img src="https://media.forgecdn.net/b.png" alt="b"></td></tr>
<tr><td><img src="https://media.forgecdn.net/c.png" alt="c"></td><td><img src="https://media.forgecdn.net/d.png" alt="d"></td></tr>
</tbody></table><p>End</p>"#;
        let segs = to_segments(&parse(html));
        assert_eq!(segs.len(), 3, "{segs:?}");
        let Segment::Grid(rows) = &segs[1] else { panic!("{segs:?}") };
        assert_eq!(rows.len(), 2);
        assert!(rows.iter().all(|r| r.len() == 2 && r.iter().all(|c| c.len() == 1)));
        assert_eq!(rows[1][0][0].url, "https://media.forgecdn.net/c.png");
    }

    /// Continuity: NeoForged's description opens with five rows of SVG
    /// badges and logos before its first paragraph. Each row is its own
    /// badge segment, in order, with the text after them: nothing is left
    /// to draw inside the text (the logos once drew over it).
    #[test]
    fn badge_rows_come_before_the_text_in_their_own_segments() {
        let html = include_str!("richtext_fixtures/descriptions/cf-continuity-neoforged.html");
        let segs = to_segments(&parse(html));
        // Segment 0 is the title; then rows of 3, 2, 1 and 3 badges.
        assert!(matches!(&segs[0], Segment::Markdown(t) if t.contains("Continuity (NeoForge)")), "{segs:?}");
        let rows: Vec<usize> = segs[1..]
            .iter()
            .map_while(|s| match s {
                Segment::Badges(b) => Some(b.len()),
                _ => None,
            })
            .collect();
        assert_eq!(rows, [3, 2, 1, 3], "{segs:?}");
        let Segment::Markdown(text) = &segs[5] else { panic!("{segs:?}") };
        assert!(text.starts_with("Continuity makes resource packs"), "{text}");
        assert!(!text.contains("!["), "no image left inside the text: {text}");
        // The coffee badge gives its height only; the page's size is kept.
        let Segment::Badges(coffee) = &segs[3] else { panic!() };
        assert_eq!((coffee[0].width, coffee[0].height), (None, Some(40)));
    }

    #[test]
    fn wide_badges_scale_down_keeping_their_shape() {
        assert_eq!(fit_badge(162., 20., 320.), (162., 20.));
        assert_eq!(fit_badge(640., 80., 320.), (320., 40.));
        assert_eq!(fit_badge(1., 1., 320.), (1., 1.));
    }

    #[test]
    fn table_with_text_stays_markdown() {
        let html = "<table><tr><td>Name</td><td><img src=\"https://x/a.png\"></td></tr></table>";
        let segs = to_segments(&parse(html));
        assert!(matches!(segs.as_slice(), [Segment::Markdown(_)]), "{segs:?}");
    }

    #[test]
    fn markdown_keeps_structure_and_escapes() {
        let blocks = super::parse(
            "<h2>Features</h2><ul><li>Fast <b>and</b> small</li></ul><p>Use *stars* <a href=\"https://x.y\">here</a></p>",
        );
        let md = super::to_markdown(&blocks);
        assert!(md.starts_with("## Features"), "{md}");
        assert!(md.contains("- Fast **and** small"), "{md}");
        assert!(md.contains("Use \\*stars\\* [here](<https://x.y>)"), "{md}");
    }

    use super::*;

    fn text(b: &Block) -> String {
        b.spans.iter().map(|s| s.text.as_str()).collect()
    }

    #[test]
    fn structure_and_styles() {
        let b = parse(
            "<h2>Changes</h2><ul><li>Fixed <strong>crash</strong> with <a href=\"https://x.y\">Create</a></li><li>Nested<ul><li>deep</li></ul></li></ul><hr><p>Thanks &amp; enjoy</p><img src=a>",
        );
        assert_eq!(b[0].kind, Kind::Heading(2));
        assert_eq!(text(&b[0]), "Changes");
        assert_eq!(b[1].kind, Kind::Bullet(0));
        assert!(b[1].spans.iter().any(|s| s.bold && s.text == "crash"));
        assert!(
            b[1].spans
                .iter()
                .any(|s| s.link.as_deref() == Some("https://x.y"))
        );
        assert!(
            b.iter()
                .any(|x| x.kind == Kind::Bullet(1) && text(x) == "deep")
        );
        assert!(b.iter().any(|x| text(x) == "Thanks & enjoy"));
        assert!(b.iter().any(|x| x.kind == Kind::Rule));
        // A relative image path is not an image.
        assert!(b.iter().all(|x| x.spans.iter().all(|s| s.image.is_none())));
    }

    #[test]
    fn images_links_and_embeds() {
        let b = parse(
            r#"<p><img src="https://cdn/x.png" alt="Banner" width="1315"></p>
<p><a href="/linkout?remoteUrl=https%253a%252f%252fpatreon.com%252fme" rel="nofollow"><img src="https://i.imgur.com/p.png" alt="Patreon"></a></p>
<p><span><iframe src="https://www.youtube.com/embed/zjnh7Rygd4M" width="560"></iframe></span></p>
<p>Text with <img src="https://cdn/i.png" width="16"> inline</p>"#,
        );
        assert_eq!(b[0].kind, Kind::Para);
        assert_eq!(b[0].spans[0].image.as_deref(), Some("https://cdn/x.png"));
        assert_eq!(b[0].spans[0].text, "Banner");
        assert_eq!(b[1].spans[0].link.as_deref(), Some("https://patreon.com/me"));
        assert_eq!(
            b[2].kind,
            Kind::Video(Video {
                url: "https://www.youtube.com/watch?v=zjnh7Rygd4M".into(),
                embed: Some("https://www.youtube.com/embed/zjnh7Rygd4M".into()),
                thumb: Some("https://img.youtube.com/vi/zjnh7Rygd4M/hqdefault.jpg".into()),
            })
        );
        assert_eq!(b[3].spans.len(), 3, "{:?}", b[3]);
        assert_eq!(b[3].spans[1].text, "image");
        assert_eq!(b[0].spans[0].width, Some(1315));
        assert_eq!(
            images(&b),
            vec![
                "https://cdn/x.png#w=1315",
                "https://i.imgur.com/p.png",
                "https://img.youtube.com/vi/zjnh7Rygd4M/hqdefault.jpg",
                "https://cdn/i.png#w=16"
            ]
        );
        let md = to_markdown(&b);
        assert!(md.contains("[![Banner](<https://cdn/x.png#w=1315>)](<https://cdn/x.png>)"), "{md}");
        assert!(md.contains("[![Patreon](<https://i.imgur.com/p.png>)](<https://patreon.com/me>)"), "{md}");
        assert!(md.contains("[![Video](<https://img.youtube.com/vi/zjnh7Rygd4M/hqdefault.jpg>)](<https://www.youtube.com/watch?v=zjnh7Rygd4M>)\n\n[▶ Watch on YouTube](<https://www.youtube.com/watch?v=zjnh7Rygd4M>)"), "{md}");
    }

    #[test]
    fn big_images_in_text_get_their_own_line() {
        // Blackey's Boss Battle: a bold name, the boss's picture, its blurb.
        let b = parse(
            r#"<div class="spoiler"><hr><strong>Ibel<img src="https://cdn/a.png"></strong>A lady who sips tea.<br><hr><p><strong>Blastray &amp; Dashblaze<img src="https://cdn/b.png"> <img src="https://cdn/c.png"></strong>Siblings.</p><h3>Head Chef <img src="https://cdn/d.png"></h3></div>"#,
        );
        let kinds: Vec<(&Kind, String, usize)> = b
            .iter()
            .map(|x| (&x.kind, text(x), x.spans.iter().filter(|s| s.image.is_some()).count()))
            .collect();
        assert_eq!(
            kinds,
            [
                (&Kind::Para, "Ibel".into(), 0),
                (&Kind::Para, "image".into(), 1),
                (&Kind::Para, "A lady who sips tea.".into(), 0),
                (&Kind::Rule, String::new(), 0),
                (&Kind::Para, "Blastray & Dashblaze".into(), 0),
                (&Kind::Para, "image image".into(), 2),
                (&Kind::Para, "Siblings.".into(), 0),
                (&Kind::Heading(3), "Head Chef".into(), 0),
                (&Kind::Para, "image".into(), 1),
            ]
        );
        assert!(b[0].spans[0].bold);
        // The pair sits side by side.
        assert!(matches!(&to_segments(&b)[..], [_, Segment::Badges(x), ..] if x.len() == 2));
    }

    #[test]
    fn video_urls() {
        let yt = |u| video_of(u).map(|v| v.url);
        let watch = Some("https://www.youtube.com/watch?v=abc_-1".to_string());
        assert_eq!(yt("https://youtu.be/abc_-1?t=3"), watch);
        assert_eq!(yt("https://m.youtube.com/watch?feature=x&v=abc_-1"), watch);
        assert_eq!(yt("https://www.youtube.com/shorts/abc_-1"), watch);
        assert_eq!(yt("//www.youtube-nocookie.com/embed/abc_-1?rel=0"), watch);
        assert_eq!(yt("https://www.youtube.com/channel/abc"), None);
        let v = video_of("https://player.vimeo.com/video/76979871?h=8272103f6e&title=0").unwrap();
        assert_eq!(v.url, "https://vimeo.com/76979871/8272103f6e");
        assert_eq!(v.embed.as_deref(), Some("https://player.vimeo.com/video/76979871?h=8272103f6e"));
        assert_eq!(v.site(), "Vimeo");
        assert_eq!(video_of("https://vimeo.com/76979871").unwrap().embed.as_deref(), Some("https://player.vimeo.com/video/76979871"));
        assert_eq!(video_of("https://vimeo.com/about"), None);
        let s = video_of("https://streamable.com/e/xyz12").unwrap();
        assert_eq!((s.url.as_str(), s.embed.as_deref()), ("https://streamable.com/xyz12", Some("https://streamable.com/e/xyz12")));
        let f = video_of("https://cdn.x/clip.WebM?v=2").unwrap();
        assert_eq!((f.url.as_str(), f.embed, f.thumb), ("https://cdn.x/clip.WebM?v=2", None, None));
        assert_eq!(video_of("https://cdn.x/clip.mp4.png"), None);
    }

    #[test]
    fn videos_become_their_own_segments() {
        let b = parse(
            r#"<p>Intro</p>
<iframe src="https://player.vimeo.com/video/123" width="640"></iframe>
<p><iframe src="https://streamable.com/e/abc"></iframe></p>
<p><a href="https://youtu.be/QQ">Trailer</a></p>
<p>See <a href="https://youtu.be/QQ">this</a> too</p>
<p><a href="https://vimeo.com/9"><img src="https://img/poster.png"></a></p>
<p>https://cdn.x/a.mp4</p>
<video controls poster="https://img/p.jpg"><source src="https://cdn.x/b.webm"><source src="https://cdn.x/b.mp4"></video>
<iframe src="https://example.com/widget"></iframe><p>End</p>"#,
        );
        let segs = to_segments(&b);
        let videos: Vec<&Video> = segs
            .iter()
            .filter_map(|s| match s {
                Segment::Video(v) => Some(v),
                _ => None,
            })
            .collect();
        let urls: Vec<&str> = videos.iter().map(|v| v.url.as_str()).collect();
        assert_eq!(
            urls,
            [
                "https://vimeo.com/123",
                "https://streamable.com/abc",
                "https://www.youtube.com/watch?v=QQ",
                "https://vimeo.com/9",
                "https://cdn.x/a.mp4",
                "https://cdn.x/b.webm"
            ]
        );
        // A linked image is the poster of a video without one.
        assert_eq!(videos[3].thumb.as_deref(), Some("https://img/poster.png"));
        assert_eq!(videos[5].thumb.as_deref(), Some("https://img/p.jpg"));
        // A video link inside a sentence stays a link; other iframes vanish.
        let text: String = segs
            .iter()
            .filter_map(|s| match s {
                Segment::Markdown(m) => Some(m.as_str()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("|");
        assert_eq!(text, "Intro|See [this](<https://youtu.be/QQ>) too|End");
        // Markdown descriptions: a lone link on its own line.
        let m = parse_markdown("Look:\n\nhttps://www.youtube.com/watch?v=QQ\n\n[![x](https://img/t.png)](https://streamable.com/zz)");
        assert!(matches!(&m[1].kind, Kind::Video(v) if v.url.ends_with("v=QQ")), "{m:?}");
        assert!(matches!(&m[2].kind, Kind::Video(v) if v.thumb.as_deref() == Some("https://img/t.png")), "{m:?}");
    }

    #[test]
    fn code_blocks_numbered_lists_and_tables() {
        let b = parse(
            "<ol><li>one</li><li>two</li></ol><pre><code>a &lt; b\n  indented\n</code></pre><table><tr><th>Key</th><th>Value</th></tr><tr><td>x<br>y</td><td><b>1</b></td></tr></table><p><span style=\"font-size:20px;color:#202c44\">About</span></p>",
        );
        assert_eq!(b[0].kind, Kind::Numbered(0));
        assert_eq!(b[1].kind, Kind::Numbered(0));
        assert_eq!(b[2].kind, Kind::Code);
        assert_eq!(text(&b[2]), "a < b\n  indented\n");
        let Kind::Row(h) = &b[3].kind else { panic!("{:?}", b[3]) };
        assert_eq!(h.len(), 2);
        let Kind::Row(r) = &b[4].kind else { panic!("{:?}", b[4]) };
        assert_eq!(r[0].iter().map(|s| s.text.as_str()).collect::<String>(), "x y");
        assert!(r[1][0].bold);
        assert_eq!(b[5].kind, Kind::Heading(3));
        assert_eq!(text(&b[5]), "About");
        let md = to_markdown(&b);
        assert!(md.starts_with("1. one\n1. two\n\n```\na < b\n  indented\n```"), "{md}");
        assert!(md.contains("| Key | Value |\n| --- | --- |\n| x y | **1** |\n\n### About"), "{md}");
    }

    #[test]
    fn plain_text_dash_lines_become_bullets() {
        let b = parse("Version 1.2<br>- fixed a thing<br>- added stuff");
        assert_eq!(b[0].kind, Kind::Para);
        assert_eq!(b[1].kind, Kind::Bullet(0));
        assert_eq!(text(&b[1]), "fixed a thing");
    }

    #[test]
    fn changelog_markdown_in_html_is_parsed() {
        let b = parse_changelog(
            "<p># Changelog - 3.0.0</p><p>## Summary</p><p>Fixed **crash** and `code`</p><p>- one</p><p>- two &amp; three</p>",
        );
        assert_eq!(b[0].kind, Kind::Heading(1));
        assert_eq!(b[1].kind, Kind::Heading(2));
        assert!(b[2].spans.iter().any(|s| s.bold && s.text == "crash"));
        assert!(b[2].spans.iter().any(|s| s.code && s.text == "code"));
        assert_eq!(b[3].kind, Kind::Bullet(0));
        assert_eq!(b[4].spans.iter().map(|s| s.text.as_str()).collect::<String>(), "two & three");
        // The same typed with line breaks in one paragraph.
        let b = parse_changelog("# Title<br>- a<br>- b");
        assert_eq!(b[0].kind, Kind::Heading(1));
        assert_eq!(b.len(), 3);
    }

    const FLAT: &str = "# Changelog  All notable changes to this project. ## [5.1.0] - 2025-03-01  ### Added - Boulders for modded ores ([#28](https://github.com/x/y/pull/28)) - Config toggles for each ore ### Fixed - Crash on **world** load ([#30](https://github.com/x/y/pull/30))";

    fn flat_checks(b: &[Block]) {
        let kinds: Vec<_> = b.iter().map(|b| b.kind.clone()).collect();
        assert_eq!(kinds[0], Kind::Heading(1));
        assert_eq!(kinds[1], Kind::Para);
        assert_eq!(kinds[2], Kind::Heading(2));
        assert_eq!(kinds[3], Kind::Heading(3));
        assert_eq!(kinds[4], Kind::Bullet(0));
        assert_eq!(kinds[5], Kind::Bullet(0));
        assert_eq!(kinds[6], Kind::Heading(3));
        assert_eq!(kinds[7], Kind::Bullet(0));
        assert!(b[4].spans.iter().any(|s| s.link.as_deref() == Some("https://github.com/x/y/pull/28") && s.text == "#28"));
        assert!(b[7].spans.iter().any(|s| s.bold && s.text == "world"));
        assert!(b.iter().all(|b| b.spans.iter().all(|s| !s.code)), "nothing monospace");
    }

    #[test]
    fn changelog_with_lost_line_breaks_comes_back() {
        // As plain paragraph text, inside <pre>, inside <code>, and as Markdown.
        flat_checks(&parse_changelog(&format!("<p>{FLAT}</p>")));
        flat_checks(&parse_changelog(&format!("<pre>{FLAT}</pre>")));
        flat_checks(&parse_changelog(&format!("<p><code>{FLAT}</code></p>")));
        flat_checks(&parse_markdown_changelog(FLAT));
    }

    #[test]
    fn changelog_markdown_in_code_keeps_its_lines() {
        let md = "# Changelog\n\n## [5.1.0]\n\n### Added\n- Boulders\n- Toggles\n";
        for html in [format!("<pre>{md}</pre>"), format!("<pre><code>{md}</code></pre>")] {
            let b = parse_changelog(&html);
            assert_eq!(b[0].kind, Kind::Heading(1), "{html}");
            assert_eq!(b.iter().filter(|b| b.kind == Kind::Bullet(0)).count(), 2);
        }
        // Text with line breaks is never re-split.
        assert_eq!(restore_breaks(md), md);
        let spaced = "## A\n- Fixed a thing - Another thing";
        assert_eq!(restore_breaks(spaced), spaced);
    }

    #[test]
    fn real_code_blocks_stay_code() {
        let b = parse_changelog("<pre>fn main() {\n    println!(\"hi\");\n}</pre>");
        assert_eq!(b.len(), 1);
        assert_eq!(b[0].kind, Kind::Code);
        let b = parse_changelog("<p>Set <code>max = 3</code> in the config</p>");
        assert_eq!(b[0].kind, Kind::Para);
        // "C#" and a lone hyphen in prose are not marks.
        assert_eq!(restore_breaks("Fixed the C# bridge - Mostly"), "Fixed the C# bridge - Mostly");
    }

    #[test]
    fn changelog_real_html_and_plain_text_unchanged() {
        let html = "<h2>Fixes</h2><ul><li>a <b>b</b></li></ul>";
        assert_eq!(parse_changelog(html), parse(html));
        let plain = "<p>Fixed the C# bridge, #1234 and 2*3*4</p><p>Bound to ` (the grave key) and a_b_c</p>";
        assert_eq!(parse_changelog(plain), parse(plain));
    }

    /// Markdown typed among the HTML of a changelog is read, as in a description.
    #[test]
    fn changelog_reads_markdown_typed_among_html() {
        let b = parse_changelog("<p>Fixed the C# bridge</p><p>Used `x` once, **really**</p>");
        assert!(b[1].spans.iter().any(|s| s.code && s.text == "x") && b[1].spans.iter().any(|s| s.bold && s.text == "really"), "{b:?}");
        let g = parse_changelog("<p>**General Update**<br>1. Adjust the denoiser<br>2. Fix bugs</p>");
        assert!(g[0].spans.iter().any(|s| s.bold && s.text == "General Update"), "{g:?}");
        // A line that starts with an escaped marker is Markdown source.
        let e = parse_changelog("<p>\\- Add support for 1.21.9</p>\n<p>\\- Fixed AO passage in ice</p>");
        assert_eq!(shape(&e), ["b0 Add support for 1.21.9", "b0 Fixed AO passage in ice"]);
    }

    /// A real CurseForge file changelog (shortened): Markdown whose line
    /// breaks were removed without a space, bold and code already HTML.
    const GLUED: &str = "# Changelog - Mod Name v4.0.2.5 (Minecraft 1.21.1, NeoForge)## ✨ New### Chinese (Simplified) translation- The mod now speaks Simplified Chinese (zh_cn), kept up by <strong>KetherINF</strong> (credited in the Mods menu), with the latest corrections.### Difficulty set by the modpack- The new option <code>difficulty.mode</code> makes it the mode of every new world. <code>/dev mod difficulty &lt;mode&gt;</code> still changes a world's mode.### <code>/dev mod doctor</code>- Prints what a bug report needs.## 🔧 Changed### Hard is now the default- New worlds start on <strong>Hard</strong>.## 🐛 Fixes### Batteries counted twice- The first upgrade was recorded twice. Shields upgraded from now on are counted right.- <code>/dev mod augment</code> made a shield with 40 batteries instead of 20.### Guide- The badge no longer covers the last line.- French: the chapter is no longer cut off.";

    #[test]
    fn changelog_with_breaks_lost_without_spaces_comes_back() {
        let b = parse_changelog(GLUED);
        let kinds: Vec<Kind> = b.iter().map(|b| b.kind.clone()).collect();
        let bullets = kinds.iter().filter(|k| **k == Kind::Bullet(0)).count();
        let heads = |n| kinds.iter().filter(|k| **k == Kind::Heading(n)).count();
        assert_eq!((heads(1), heads(2), heads(3), bullets), (1, 3, 6, 8), "{kinds:?}");
        assert_eq!(text(&b[0]), "Changelog - Mod Name v4.0.2.5 (Minecraft 1.21.1, NeoForge)");
        assert!(b.iter().all(|b| !text(b).contains("##") && !text(b).contains("- ") || b.kind == Kind::Heading(1)));
        // Bold and code survive, and `<mode>` is text, not a tag.
        assert!(b.iter().flat_map(|b| &b.spans).any(|s| s.bold && s.text == "KetherINF"));
        assert!(b.iter().flat_map(|b| &b.spans).any(|s| s.code && s.text == "/dev mod difficulty <mode>"));
        // A sentence end followed by `- ` splits a list; the heading holding code ends at its own `- `.
        assert!(b.iter().any(|b| b.kind == Kind::Heading(3) && text(b) == "/dev mod doctor"));
        assert!(b.iter().any(|b| b.kind == Kind::Bullet(0) && text(b) == "/dev mod augment made a shield with 40 batteries instead of 20."));
        // The same typed as Markdown (Modrinth, GitHub).
        let md = GLUED.replace("<strong>", "**").replace("</strong>", "**").replace("<code>", "`").replace("</code>", "`").replace("&lt;", "<").replace("&gt;", ">");
        let m: Vec<Kind> = parse_markdown_changelog(&md).iter().map(|b| b.kind.clone()).collect();
        assert_eq!(m.iter().filter(|k| **k == Kind::Bullet(0)).count(), 8);
    }

    /// Changelogs that are fine as they are must come back unchanged.
    #[test]
    fn changelog_breaks_restore_leaves_good_text_alone() {
        let one_line = [
            "Fixed the mod-name crash - Mostly on mac",
            "Works with 1.20.1 - 1.21.1, see #1234 and C# code",
            "Fixed C## thing and a-b- Cde",
            "Fixed a crash. - Another sentence. See https://example.com/page#top for more",
            "Fixed: state-of-the-art- Art",
            // Glued, but once is not proof.
            "Notes: done.- Next",
            "Changelog: done.## Next",
        ];
        for s in one_line {
            assert_eq!(restore_breaks(s), s, "{s}");
            let html = format!("<p>{s}</p>");
            assert_eq!(parse_changelog(&html), parse(&html), "{s}");
        }
        let multi = [
            "# Changelog\n\n## [5.1.0] - 2025-03-01\n\n### Added\n- Boulders for modded ores\n- Toggles\n\n### Fixed\n- Crash on world load- Mostly\n",
            "Fixed the C# bridge\nUpdated mod-name\n\n- one - two\n- see #1234\n",
        ];
        for s in multi {
            assert_eq!(restore_breaks(s), s, "{s}");
            assert_eq!(parse_markdown_changelog(s), parse_markdown(s), "{s}");
        }
        // Real HTML lists and headings keep going through the HTML parser.
        let html = "<h2>New</h2><ul><li>Added <code>x</code>- see below</li><li>Fixed a-b</li></ul><p>done.## not a heading</p>";
        assert_eq!(parse_changelog(html), parse(html));
    }

    /// A real CurseForge description (shortened): Markdown typed into the
    /// editor, one `<p>` per line and `<br>` inside lists.
    const TYPED_MD: &str = "<p># Mod Plus</p>\n<p>An addon for Mod, adding seeds.</p>\n<p>Available for **Minecraft 1.21.1** and **26.1.2** (NeoForge).</p>\n<p>## \u{1F331} New Seeds</p>\n<p>- **Mekanism**: alloys, fuel<br>- **Nuclear line**: uranium<br>- **Fusion line**: tritium (needs Generators)</p>\n<p>Search `@modplus` in JEI.</p>\n<p>## \u{26A1} Energy</p>\n<p>- **Plant Controller**: sort your plants<br>&nbsp; - Teleport Upgrade: drops go to a chest<br>&nbsp; - Animation Upgrade: fixed growth stage</p>\n<p>Grows 15&times;15&times;15.</p>";

    #[test]
    fn description_typed_as_markdown_is_read_as_markdown() {
        let b = parse_description(TYPED_MD);
        let kinds: Vec<&Kind> = b.iter().map(|b| &b.kind).collect();
        let heads = |n| kinds.iter().filter(|k| ***k == Kind::Heading(n)).count();
        assert_eq!((heads(1), heads(2)), (1, 2), "{kinds:?}");
        assert_eq!(text(&b[0]), "Mod Plus");
        assert!(b.iter().all(|b| !text(b).contains("**") && !text(b).contains("##") && !text(b).starts_with("- ")), "{b:?}");
        assert!(b.iter().flat_map(|b| &b.spans).any(|s| s.bold && s.text == "Minecraft 1.21.1"));
        assert!(b.iter().flat_map(|b| &b.spans).any(|s| s.code && s.text == "@modplus"));
        assert!(b.iter().any(|b| matches!(b.kind, Kind::Bullet(_)) && text(b) == "Nuclear line: uranium"));
        assert!(b.iter().any(|b| matches!(b.kind, Kind::Bullet(_)) && text(b).contains("Teleport Upgrade")));
        assert!(b.iter().any(|b| text(b) == "Grows 15\u{D7}15\u{D7}15."));
    }

    /// The editor's italics and strikethrough survive the Markdown route; bold
    /// keeps its marks against the text; underline has no block counterpart.
    #[test]
    fn description_typed_as_markdown_keeps_editor_styles() {
        let html = "<p># Title</p>\n<p>## Part</p>\n<p>Some <em>slanted</em> and <i>leaning</i> and <s>old</s> and <del>gone</del>, <u>under</u> text.</p>\n<p>A <strong>bold </strong>word, <b> padded</b>, <b><b>nested</b></b>, <b> </b>empty.</p>";
        let b = parse_description(html);
        let spans: Vec<&Span> = b.iter().flat_map(|b| &b.spans).collect();
        let has = |t: &str, bold, italic, strike| spans.iter().any(|s| (s.text.as_str(), s.bold, s.italic, s.strike) == (t, bold, italic, strike));
        assert!(has("slanted", false, true, false) && has("leaning", false, true, false), "{b:?}");
        assert!(has("old", false, false, true) && has("gone", false, false, true), "{b:?}");
        assert!(spans.iter().any(|s| s.text.contains("under") && !s.bold && !s.italic), "underline drops, text stays: {b:?}");
        assert!(has("bold", true, false, false) && has("padded", true, false, false) && has("nested", true, false, false), "{b:?}");
        let all: String = b.iter().map(text).collect::<Vec<_>>().join("|");
        assert!(all.contains("A bold word, padded, nested, empty."), "{all}");
        assert!(!all.contains("**"), "{all}");
    }

    /// Descriptions that are fine as they are must come back exactly as
    /// `parse` makes them.
    #[test]
    fn description_good_shapes_stay_as_they_are() {
        let pages = [
            // Plain text with the characters Markdown uses.
            "<p>Written in C# and C## for 1.20.1 - 1.21.1. See #1234 and #5678.</p>",
            "<p>2*3*4 = 24, snake_case_name, 5 * 6 * 7, a * b, 3 < 4, Q&amp;A, C:\\Users\\me\\mods, see https://x.y/a_b_c/_d_ and **</p>",
            "<p>Press [Esc] or [1] then (x) and [a]b(c).</p>",
            // A lone Markdown-looking line is not proof.
            "<p>## Not a heading</p><p>Some text</p>",
            "<p>&gt; arrow</p><p>Some text</p>",
            // A config snippet whose comments start with `#`.
            "<p>colors {<br>&nbsp; # [default: #FF996922]<br>&nbsp; S:a=#FF996922</p><p>&nbsp; # [default: #FF5A3A1D]<br>&nbsp; S:b=#FF5B3B1D</p>",
            "<p>[general]<br># Range: 0 ~ 100<br>size = 5<br># Range: 0 ~ 9<br>depth = 2</p>",
            // `#` and `**` in a list item, code, an embed or a link.
            "<ul><li>## one</li><li>## two</li></ul><p>Done</p>",
            "<pre># install\n## then run\n**x** **y**</pre><p>done</p>",
            "<p>Set <code>**a**</code> and <code>## b</code></p><p><code># c</code> <code># d</code></p>",
            "<p><a href=\"https://x.y\">**not bold**</a> and <kbd>_k_</kbd></p>",
            "<table><tr><td>**a**</td><td>`b`</td></tr></table>",
            // Real HTML.
            "<p><strong>Features</strong></p><p>Plain text</p>",
            "<h2>Features</h2><p>Text with <em>style</em></p>",
            "<p>&nbsp;</p>",
            "",
        ];
        for h in pages {
            assert_eq!(parse_description(h), parse(h), "{h}");
        }
    }

    /// Markdown typed among real HTML is read; what is around it is not touched.
    #[test]
    fn description_reads_markdown_typed_among_html() {
        let d = |h: &str| shape(&parse_description(h));
        // Bold, italic, code, strike and links in a text node.
        let b = parse_description("<p>Use **at your own risk**, *really*, `x`, ~~old~~ and [docs](https://x.y). Not snake_case_name or 2*3*4.</p>");
        let styled: Vec<(&str, bool, bool, bool, bool)> =
            b[0].spans.iter().filter(|s| s.bold || s.italic || s.code || s.strike || s.link.is_some()).map(|s| (s.text.as_str(), s.bold, s.italic, s.code, s.strike)).collect();
        assert_eq!(
            styled,
            [("at your own risk", true, false, false, false), ("really", false, true, false, false), ("x", false, false, true, false), ("old", false, false, false, true), ("docs", false, false, false, false)],
            "{b:?}"
        );
        assert!(text(&b[0]).ends_with("Not snake_case_name or 2*3*4."), "{b:?}");
        // Typed headings, on a page with real HTML around them.
        assert_eq!(d("<h2>Features</h2><p># one</p><p>## two</p><p>**a** **b**</p>"), ["h2 Features", "h1 one", "h2 two", "p a b"]);
        assert_eq!(d("<p># one</p><p>## two ##</p><table><tr><td>**a**</td><td>**b**</td></tr></table>")[..2], ["h1 one", "h2 two"]);
        let t = parse_description("<p># one</p><p>## two</p><table><tr><td>**a**</td><td>**b**</td></tr></table>");
        assert!(matches!(&t[2].kind, Kind::Row(c) if c[0][0].text == "**a**" && !c[0][0].bold), "{t:?}");
        // A heading line over a list, after a blank line, with a leading `<br>` and a nbsp.
        assert_eq!(
            d("<p><br># Trailer:</p><p>### Basic info:<br>- one<br>- two</p><p>text<br>&nbsp;<br>## Install</p>"),
            ["h1 Trailer:", "h3 Basic info:", "b0 one", "b0 two", "p text", "h2 Install"]
        );
        assert_eq!(d("<p>&nbsp;# Bandit Village</p><div>### This <strong>pack</strong> aims</div>"), ["h1 Bandit Village", "h3 This pack aims"]);
        // Marks inside a heading's own tags, and on a real heading.
        assert_eq!(d("<div><strong># </strong><span><strong>Title</strong></span></div><p>## Next</p>"), ["h1 Title", "h2 Next"]);
        assert_eq!(d("<h3><span style=\"color:#f00\">## 1.16 beta! ##</span></h3><p>text</p>"), ["h3 1.16 beta!", "p text"]);
        // The config lines stay, the typed bold does not.
        let c = parse_description("<p>colors {<br># [default: #FF9]<br>S:a=#FF9</p><p># [default: #FF5]<br>S:b=#FF5</p><p>**x** and **y**</p>");
        assert!(c.iter().all(|b| b.kind == Kind::Para), "{c:?}");
        assert!(text(&c[3]).starts_with("# [default: #FF5]"), "{c:?}");
        assert!(c.last().unwrap().spans.iter().any(|s| s.bold && s.text == "y"), "{c:?}");
        // A quote, on a page that has Markdown otherwise.
        assert_eq!(d("<p>&gt; <strong>Note</strong>: careful</p><p>**Bold** line</p>"), ["p* Note: careful", "p Bold line"]);
        // A link without an address leaves its text as it is; pictures read too.
        assert_eq!(d("<p>[Forge](Kreezxil) and [a](#top)</p>"), ["p [Forge](Kreezxil) and [a](#top)"]);
        let img = parse_description("<p>Look ![shot](https://x.y/a.png) here **now**</p>");
        assert!(img.iter().flat_map(|b| &b.spans).any(|s| s.image.as_deref() == Some("https://x.y/a.png")), "{img:?}");
    }

    /// A CurseForge changelog that is escaped Markdown with its breaks lost
    /// (a shader's `\## New Features \* item \* item ## Fixes \* item`), with a
    /// link CurseForge's autolinker mangled in it.
    #[test]
    fn escaped_flat_markdown_reads_as_headings_and_bullets() {
        let html = r#"<p>\## New Features \* Colorwheel (1.2.9+ only) integration is now available (closes \[#14\]([https://x.y/issues/14))](<a href="https://x.y/issues/14/)/))" target="_blank" rel="nofollow">https://x.y/issues/14\)\))</a>. \* The target is configurable. \* The default has been lowered from 0.5 to 0.3. ## Improvements \* The BRDF is faster. ## Fixed Issues \* Vertex alpha overflows. \[GitHub Release\]([https://x.y/v2.8.0](<a href="https://x.y/v2.8.0)" target="_blank" rel="nofollow">https://x.y/v2.8.0)</a>)</p>"#;
        let b = parse_changelog(html);
        assert_eq!(
            shape(&b),
            [
                "h2 New Features",
                "b0 Colorwheel (1.2.9+ only) integration is now available (closes #14.",
                "b0 The target is configurable.",
                "b0 The default has been lowered from 0.5 to 0.3.",
                "h2 Improvements",
                "b0 The BRDF is faster.",
                "h2 Fixed Issues",
                "b0 Vertex alpha overflows. GitHub Release",
            ],
            "{b:?}"
        );
        let links: Vec<(&str, &str)> = b.iter().flat_map(|b| &b.spans).filter_map(|s| Some((s.text.as_str(), s.link.as_deref()?))).collect();
        assert_eq!(links, [("#14", "https://x.y/issues/14"), ("GitHub Release", "https://x.y/v2.8.0")], "{b:?}");
        // The same without the backslashes, and a plain text with the characters.
        assert_eq!(shape(&parse_markdown_changelog("## A * One * Two ## B * Three")), ["h2 A", "b0 One", "b0 Two", "h2 B", "b0 Three"]);
        for plain in ["Price \\* tax and 2 * Three", "a \\## b", "5 * Dragons and 3 + Cats"] {
            assert_eq!(restore_breaks(plain), plain);
        }
    }

    /// Entities escaped twice in a CurseForge page read as the character; samples
    /// of HTML, in `<pre>` or `<code>`, and Markdown, keep what was typed.
    #[test]
    fn markdown_links_and_pictures_curseforge_autolinked_are_links_and_pictures() {
        let b = parse_changelog("<p>See ![shot](<a href=\"/linkout?remoteUrl=https%253a%252f%252fx.y%252fa.png\" target=\"_blank\" rel=\"nofollow\">https://x.y/a.png</a>) and [docs](<a href=\"https://x.y/d\">https://x.y/d</a>) here.</p>");
        let spans: Vec<&Span> = b.iter().flat_map(|b| &b.spans).collect();
        assert!(spans.iter().any(|s| s.image.as_deref() == Some("https://x.y/a.png") && s.text == "shot"), "{b:?}");
        assert!(spans.iter().any(|s| s.link.as_deref() == Some("https://x.y/d") && s.text == "docs"), "{b:?}");
        assert!(!b.iter().map(text).any(|t| t.contains('!') || t.contains("](")), "{b:?}");
        // The autolinker took the closing parenthesis into the address.
        let b = parse_changelog("<p>or [via the Message system](<a href=\"https://x.y/send)\" target=\"_blank\">https://x.y/send)</a>, THANK YOU! A [page](<a href=\"https://x.y/a_(b)\">https://x.y/a_(b)</a>) too.</p>");
        let links: Vec<(&str, &str)> = b.iter().flat_map(|b| &b.spans).filter_map(|s| Some((s.text.as_str(), s.link.as_deref()?))).collect();
        assert_eq!(links, [("via the Message system", "https://x.y/send"), ("page", "https://x.y/a_(b)")], "{b:?}");
        assert_eq!(text(&b[0]), "or via the Message system, THANK YOU! A page too.");
    }

    #[test]
    fn mangled_pictures_in_links_and_escaped_anchors_read_right() {
        // `[![alt](img)](url)` badges, and bold around a picture.
        let b = parse_description("<p>[![Discord](<a href=\"https://x.y/d.svg\">https://x.y/d.svg</a>)](<a href=\"https://discord.gg/q\">https://discord.gg/q</a>) text</p><p>**![](<a href=\"https://x.y/b.png\">https://x.y/b.png</a>)**</p>");
        let spans: Vec<&Span> = b.iter().flat_map(|b| &b.spans).collect();
        assert!(spans.iter().any(|s| s.image.as_deref() == Some("https://x.y/d.svg") && s.link.as_deref() == Some("https://discord.gg/q")), "{b:?}");
        assert!(spans.iter().any(|s| s.image.as_deref() == Some("https://x.y/b.png")), "{b:?}");
        assert!(!b.iter().map(text).any(|t| t.contains("**") || t.contains("](") || t.contains('[')), "{b:?}");
        // An escaped `<a href>` whose address was autolinked.
        let b = parse_changelog("<ul>&lt;li&gt;&lt;a href=\"<a href=\"https://x.y/t?p=2&amp;amp;t=1\" target=\"_blank\">https://x.y/t</a>\"&gt;23604&lt;/a&gt; Fixed roads&lt;/li&gt;</ul>");
        let spans: Vec<&Span> = b.iter().flat_map(|b| &b.spans).collect();
        assert!(spans.iter().any(|s| s.text == "23604" && s.link.is_some()), "{b:?}");
        assert!(!b.iter().map(text).any(|t| t.contains('<') || t.contains("href")), "{b:?}");
    }

    #[test]
    fn double_escaped_entities_read_as_the_character() {
        let flat = |b: &[Block]| -> String { b.iter().map(text).collect::<Vec<_>>().join("|") };
        let html = "<p>Mods Updated:<br>A-1.jar -&amp;gt; A-2.jar<br>Q&amp;amp;A, 1 &amp;lt; 2, &amp;quot;x&amp;quot;, it&amp;#x27;s, List&lt;T&gt;, 2 -&gt; 3</p>";
        for b in [parse_changelog(html), parse_description(html)] {
            let t = flat(&b);
            assert!(t.contains("A-1.jar -> A-2.jar") && t.contains("Q&A, 1 < 2, \"x\", it's, List<T>, 2 -> 3"), "{t}");
        }
        // A placeholder in code; samples of HTML stay.
        let code = "<p>Delete <code>saves/&amp;lt;save name&amp;gt;/a.toml</code> and <code>&amp;lt;div class=&amp;quot;x&amp;quot;&amp;gt;</code></p><pre>a &amp;gt; b &amp;lt;i&amp;gt;</pre>";
        let t = flat(&parse_changelog(code));
        assert!(t.contains("saves/<save name>/a.toml"), "{t}");
        assert!(t.contains("&lt;div class=&quot;x&quot;&gt;") && t.contains("a &gt; b &lt;i&gt;"), "{t}");
        // An address with a doubled ampersand.
        let b = parse_description("<p><a href=\"https://x.y/?a=1&amp;amp;b=2\">https://x.y/?a=1&amp;amp;b=2</a></p>");
        assert_eq!(b[0].spans[0].link.as_deref(), Some("https://x.y/?a=1&b=2"), "{b:?}");
        assert_eq!(b[0].spans[0].text, "https://x.y/?a=1&b=2");
        // Markdown keeps what the author typed.
        assert_eq!(flat(&parse_markdown("A &amp;gt; B")), "A &gt; B");
        assert_eq!(flat(&parse_markdown_changelog("A -&amp;gt; B")), "A -&gt; B");
    }

    /// Inline tags (`<tt>`, `<kbd>`, `<del>`, `<small>`, `<menu>`...) never show as typed,
    /// raw or escaped, in HTML and in Markdown with raw HTML in it. Code-like ones
    /// become code, `<del>`/`<s>`/`<strike>` strikethrough, the rest drop the tag
    /// and keep the text (the block model has no underline).
    #[test]
    fn inline_tags_never_show_as_text() {
        let flat = |b: &[Block]| -> String { b.iter().map(text).collect::<Vec<_>>().join("|") };
        let kinds = |b: &[Block]| -> Vec<(String, bool, bool)> { b.iter().flat_map(|b| &b.spans).map(|s| (s.text.clone(), s.code, s.strike)).collect() };
        for html in [
            "<p>Full Changelog: <tt>v1...v2</tt> <kbd>K</kbd> <samp>s</samp> <var>v</var></p>",
            "<p>Full Changelog: &lt;tt&gt;v1...v2&lt;/tt&gt; &lt;kbd&gt;K&lt;/kbd&gt; &lt;samp&gt;s&lt;/samp&gt; &lt;var&gt;v&lt;/var&gt;</p>",
        ] {
            for b in [parse(html), parse_changelog(html), parse_description(html)] {
                let k = kinds(&b);
                assert_eq!(flat(&b), "Full Changelog: v1...v2 K s v", "{html}");
                assert!(k.iter().any(|(t, c, _)| t == "v1...v2" && *c), "{k:?}");
                assert!(k.iter().any(|(t, c, _)| t == "K" && *c) && k.iter().any(|(t, c, _)| t == "v" && *c), "{k:?}");
            }
        }
        // Struck, and tags that only drop: the text stays.
        let esc = "<p>&lt;del&gt;old&lt;/del&gt; &lt;s&gt;gone&lt;/s&gt; &lt;strike&gt;x&lt;/strike&gt; &lt;ins&gt;new&lt;/ins&gt; H&lt;sub&gt;2&lt;/sub&gt;O &lt;small&gt;fine&lt;/small&gt; &lt;mark&gt;hi&lt;/mark&gt; E=mc&lt;sup&gt;2&lt;/sup&gt;</p>";
        let b = parse(esc);
        assert_eq!(flat(&b), "old gone x new H2O fine hi E=mc2", "{b:?}");
        assert_eq!(kinds(&b).iter().filter(|(_, _, s)| *s).map(|(t, _, _)| t.as_str()).collect::<Vec<_>>(), ["old", "gone", "x"], "{b:?}");
        // An escaped, empty `<menu>` and a pasted page's attributed tags leave nothing behind.
        let junk = "<p>Hi &lt;menu id=&quot;m1&quot; type=&quot;context&quot;&gt;&lt;/menu&gt;&lt;input id=&quot;q&quot; style=&quot;display:none&quot;&gt; there &lt;font color=&quot;red&quot;&gt;red&lt;/font&gt;</p>";
        assert_eq!(flat(&parse(junk)), "Hi |there red");
        // A placeholder in a command, and generics, stay as typed.
        let keep = "<p>/timer &lt;time&gt; &lt;label&gt; and List&lt;T&gt; and &lt;modid&gt;, 1 &lt; 2</p>";
        assert_eq!(flat(&parse(keep)), "/timer <time> <label> and List<T> and <modid>, 1 < 2");
        // Markdown with raw HTML typed in it.
        let md = "Full Changelog: <tt>a...b</tt>, <u>under</u>, <small>x</small>, <del>old</del>, <b>bold</b> and `<tt>` in code";
        let b = parse_markdown(md);
        assert_eq!(flat(&b), "Full Changelog: a...b, under, x, old, bold and <tt> in code", "{b:?}");
        assert!(kinds(&b).iter().any(|(t, c, _)| t == "a...b" && *c) && kinds(&b).iter().any(|(t, _, s)| t == "old" && *s), "{b:?}");
        // A changelog that is Markdown with these tags in it.
        let log = "<p># Changes</p><p>- <tt>abc</tt> fixed <kbd>F3</kbd></p><p>- **bold** <del>old</del></p>";
        let b = parse_changelog(log);
        assert_eq!(shape(&b), ["h1 Changes", "b0 abc fixed F3", "b0 bold old"], "{b:?}");
    }

    /// `+ item` is a bullet like `- item` and `* item`, but only as the first
    /// thing on a line: a `+` in prose stays text.
    #[test]
    fn plus_lines_are_bullets() {
        assert_eq!(shape(&parse("<p>+ one<br>+ two</p>")), ["b0 one", "b0 two"]);
        assert_eq!(shape(&parse_changelog("<p>Changes:<br>+ one<br>+ two<br>- three</p>")), ["p Changes:", "b0 one", "b0 two", "b0 three"]);
        assert_eq!(md_shape("+ one\n+ two\n  + nested"), ["b0 one", "b0 two", "b1 nested"]);
        for plain in ["<p>1 + 2 = 3, C++ code, a +b, 5+ and +1 point</p>", "<p>+1 point</p><p>++ x</p>", "<p>a<br>b + c</p>"] {
            assert!(shape(&parse(plain)).iter().all(|l| l.starts_with("p ")), "{plain}");
            assert_eq!(parse_changelog(plain), parse(plain), "{plain}");
        }
        assert_eq!(md_shape("1 + 2 and C++\n+1 point"), ["p 1 + 2 and C++ +1 point"]);
    }

    /// Blocks as one short line each: `h2 Title`, `p text`, `b0 item`, `rule`.
    /// Italic-only text gets a `*` after the tag (`p* quoted`).
    fn shape(blocks: &[Block]) -> Vec<String> {
        blocks
            .iter()
            .map(|b| {
                let tag = match &b.kind {
                    Kind::Para => "p".to_string(),
                    Kind::Heading(n) => format!("h{n}"),
                    Kind::Bullet(d) => format!("b{d}"),
                    Kind::Numbered(d) => format!("n{d}"),
                    Kind::Rule => "rule".to_string(),
                    Kind::Code => "code".to_string(),
                    Kind::Row(_) => "row".to_string(),
                    Kind::Video(_) => "video".to_string(),
                };
                let italic = !b.spans.is_empty() && b.spans.iter().all(|s| s.italic);
                format!("{tag}{} {}", if italic { "*" } else { "" }, text(b).trim())
            })
            .collect()
    }

    fn md_shape(md: &str) -> Vec<String> {
        shape(&parse_markdown(md))
    }

    /// Markdown that already rendered right must keep coming out the same.
    #[test]
    fn markdown_good_shapes_stay_as_they_are() {
        // Quotes: one italic paragraph per line, not run together.
        assert_eq!(md_shape("> one\n> two\n\nafter"), ["p* one", "p* two", "p after"]);
        assert_eq!(md_shape("> **bold** and *more*"), ["p* bold and more"]);
        // `>` that is not a quote.
        assert_eq!(md_shape(">_< sad\n>= 5"), ["p >_< sad >= 5"]);
        // Headings, and `#` that is not one.
        assert_eq!(
            md_shape("# One\n## Two\n###### Six\n####### Seven\n#hashtag\nSee #1234 and C#"),
            ["h1 One", "h2 Two", "h6 Six", "p ####### Seven #hashtag See #1234 and C#"]
        );
        // Lists, nesting, numbers.
        assert_eq!(md_shape("- a\n  - b\n- c\n\n1. x\n2. y"), ["b0 a", "b1 b", "b0 c", "n0 x", "n0 y"]);
        // Code stays code: `#`, `>` and `**` in it stay as typed.
        assert_eq!(
            md_shape("```\n# not a heading\n> not a quote\n**x**\n```\nafter"),
            ["code # not a heading\n> not a quote\n**x**", "p after"]
        );
        // Rules; a `---` under a line of text stays a rule.
        assert_eq!(md_shape("a\n\n---\n\n***\n\n___\n\nb"), ["p a", "rule ", "rule ", "rule ", "p b"]);
        assert_eq!(md_shape("text\n---\nmore"), ["p text", "rule ", "p more"]);
        // Text with the characters Markdown uses and nothing to close them.
        let plain = "2 * 3 = 6, snake_case, a_b_c, 5 > 3, C:\\Users\\me, <3, a - b";
        assert_eq!(md_shape(plain), [format!("p {plain}")]);
        // Tables.
        let t = parse_markdown("| a | b |\n|---|---|\n| 1 | 2 |\n\nafter");
        assert!(matches!(t.as_slice(), [Block { kind: Kind::Row(_), .. }, Block { kind: Kind::Row(_), .. }, _]), "{t:?}");
        // A list item's second line stays with its item only when indented.
        assert_eq!(md_shape("- one\ntwo"), ["b0 one", "p two"]);
    }

    #[test]
    fn markdown_headings_follow_commonmark() {
        // A closing run of `#`, a tab, an empty one, and `#` inside the title.
        assert_eq!(md_shape("## Title ##\n#\tTabbed\n###### Six ######\n# C#\n#\n## \nafter"), ["h2 Title", "h1 Tabbed", "h6 Six", "h1 C#", "p after"]);
        // An empty heading line doesn't swallow the line after it.
        assert_eq!(md_shape("##\nText follows"), ["p Text follows"]);
        // `Title` over `=====`.
        assert_eq!(md_shape("Title\n=====\nbody"), ["h1 Title", "p body"]);
        assert_eq!(md_shape("Two\nlines\n==\nbody"), ["h1 Two lines", "p body"]);
        assert_eq!(md_shape("=====\nnot under text"), ["p ===== not under text"]);
        // A list item that is a heading.
        assert_eq!(md_shape("- ## In a list\n  more text\n- plain"), ["h2 In a list", "p more text", "b0 plain"]);
        assert_eq!(md_shape("- ### Replaced [a](https://x.y) with b\n- #### Mods"), ["h3 Replaced a with b", "h4 Mods"]);
    }

    #[test]
    fn markdown_quotes_keep_headings_lists_and_code() {
        assert_eq!(md_shape("> ### Title\n> - a\n> - b\n>\n> text"), ["h3 Title", "b0* a", "b0* b", "p* text"]);
        assert_eq!(md_shape(">### Tight\n>text"), ["h3 Tight", "p* text"]);
        assert_eq!(md_shape("> > nested\n> back"), ["p* nested", "p* back"]);
        assert_eq!(md_shape("> ```\n> # code\n> ```"), ["code # code"]);
        assert_eq!(md_shape("> | a | b |\n> |---|---|\n> | 1 | 2 |").len(), 2);
        // A lone `>` shows nothing.
        assert_eq!(md_shape(">\n>\ntext\n>"), ["p text"]);
        // A quote in a list item stays where it is.
        assert_eq!(md_shape("- item\n  > quoted\n- next"), ["b0 item", "p* quoted", "b0 next"]);
        // A tag spread over lines keeps its closing `>`.
        let b = parse_markdown("<a href=\"https://x.y\">\n  <img\n    src=\"https://x.y/i.png\"\n  >\n</a>");
        assert!(b.iter().any(|b| b.spans.iter().any(|s| s.image.is_some())), "{b:?}");
        assert!(b.iter().all(|b| !text(b).contains('>')), "{b:?}");
    }

    #[test]
    fn markdown_fences_and_rules() {
        assert_eq!(md_shape("~~~\n# in tilde\n~~~\nafter"), ["code # in tilde", "p after"]);
        // A shorter run inside a longer fence is code.
        assert_eq!(md_shape("````\n```\nnested\n```\n````\nafter"), ["code ```\nnested\n```", "p after"]);
        // Any run of three or more, spaces allowed.
        assert_eq!(md_shape("a\n\n-----\n\n_ _ _\n\n* * *\n\n________\n\nb"), ["p a", "rule ", "rule ", "rule ", "rule ", "p b"]);
        // But not text that starts like one.
        assert_eq!(md_shape("--\n**bold**"), ["p -- bold"]);
    }

    #[test]
    fn markdown_backslash_escapes_make_punctuation_text() {
        assert_eq!(
            md_shape("\\[DARK\\] pack \\*note\\* \\_x\\_ 3\\.5 \\\\ done"),
            ["p [DARK] pack *note* _x_ 3.5 \\ done"]
        );
        // The shrug, as GitHub shows it.
        assert_eq!(md_shape("¯\\\\\\_(ツ)\\_/¯"), ["p ¯\\_(ツ)_/¯"]);
        // A backslash before a letter is a backslash.
        assert_eq!(md_shape("C:\\Users\\me\\mods"), ["p C:\\Users\\me\\mods"]);
        // In link text and in code.
        let b = parse_markdown("[\\[x\\] pack](https://a.b) and `C:\\.mc` and \\<tag\\>");
        assert_eq!(text(&b[0]), "[x] pack and C:\\.mc and <tag>");
        assert!(b[0].spans.iter().any(|s| s.link.as_deref() == Some("https://a.b") && s.text == "[x] pack"));
        assert!(b[0].spans.iter().any(|s| s.code && s.text == "C:\\.mc"));
    }

    #[test]
    fn markdown_list_items_wrap_and_hard_break() {
        // A wrapped item is one item; markers can span the wrap.
        assert_eq!(md_shape("- one\n  continues here\n- two"), ["b0 one continues here", "b0 two"]);
        let b = parse_markdown("- a **bold\n  words** d\n  1. x\n  2. y");
        assert!(b[0].spans.iter().any(|s| s.bold && s.text == "bold words"), "{b:?}");
        assert_eq!(text(&b[0]), "a bold words d");
        // A backslash ends a line hard, and only when a line follows.
        assert_eq!(md_shape("line one\\\nline two"), ["p line one", "p line two"]);
        assert_eq!(md_shape("ends with \\"), ["p ends with \\"]);
        assert_eq!(md_shape("- **Title**\\\n  description"), ["b0 Title description"]);
    }

    #[test]
    fn named_entities_decode() {
        assert_eq!(decode_entities("&laquo;a&raquo; &scaron; &hearts; &Omega;&alpha;&sigma;&sigmaf; &check; &frac12;"), "«a» š ♥ Ωασς ✓ ½");
        assert_eq!(decode_entities("&zwj;&lrm;"), "\u{200D}\u{200E}");
        // What isn't an entity stays.
        assert_eq!(decode_entities("AT&T; &nosuchthing; & &"), "AT&T; &nosuchthing; & &");
    }

    #[test]
    fn markdown_emphasis_next_to_cjk_punctuation() {
        let b = parse_markdown("**例如，如果水位提高 10。**这是因为 和 是**（注意）**文字 以及**「引用」**。");
        let bold: Vec<&str> = b[0].spans.iter().filter(|s| s.bold).map(|s| s.text.as_str()).collect();
        assert_eq!(bold, ["例如，如果水位提高 10。", "（注意）", "「引用」"], "{b:?}");
        assert!(!text(&b[0]).contains("**"));
        // Ordinary text is unchanged.
        assert_eq!(md_shape("a**b** and 2**3 = 8"), ["p ab and 2**3 = 8"]);
    }

    #[test]
    fn markdown_structure() {
        let b = parse_markdown(
            "## Changes
- Fixed **crash** with [Create](https://x.y)
  - nested `code`

Thanks *all*

---
end",
        );
        assert_eq!(b[0].kind, Kind::Heading(2));
        assert_eq!(b[1].kind, Kind::Bullet(0));
        assert!(b[1].spans.iter().any(|s| s.bold && s.text == "crash"));
        assert!(
            b[1].spans
                .iter()
                .any(|s| s.link.as_deref() == Some("https://x.y"))
        );
        assert!(
            b.iter()
                .any(|x| x.kind == Kind::Bullet(1) && x.spans.iter().any(|s| s.code))
        );
        assert!(
            b.iter()
                .any(|x| x.spans.iter().any(|s| s.italic && s.text == "all"))
        );
        assert!(b.iter().any(|x| x.kind == Kind::Rule));
    }

    #[test]
    fn markdown_images_code_and_tables() {
        let b = parse_markdown(
            "[![Badge](https://img/b.png)](https://site) and ![Shot](https://img/s.png \"Title\")

1. first
2. second

```
let x = 1;
```

| A | B |
|---|---|
| `a|b` | 2 |

<img src=\"https://img/h.png\" width=\"200\">",
        );
        assert_eq!(b[0].spans[0].image.as_deref(), Some("https://img/b.png"));
        assert_eq!(b[0].spans[0].link.as_deref(), Some("https://site"));
        // Text between big images puts each on its own line.
        assert_eq!(text(&b[1]), "and");
        assert_eq!(b[2].spans[0].image.as_deref(), Some("https://img/s.png"));
        assert_eq!(b[3].kind, Kind::Numbered(0));
        assert_eq!(b[5].kind, Kind::Code);
        assert_eq!(text(&b[5]), "let x = 1;\n");
        let Kind::Row(r) = &b[7].kind else { panic!("{:?}", b[7]) };
        assert_eq!(r[0][0].text, "a|b");
        assert!(r[0][0].code);
        assert_eq!(b[8].spans[0].image.as_deref(), Some("https://img/h.png"));
        assert_eq!(b[8].spans[0].width, Some(200));
    }

    #[test]
    fn entities() {
        assert_eq!(
            decode_entities("a &amp; b &#8217; &#x2014; &bogus"),
            "a & b ’ — &bogus"
        );
        assert_eq!(decode_entities("Pok&eacute;mon &Ouml; &ntilde; &ccedil; &xacute;"), "Pokémon Ö ñ ç &xacute;");
        // Moonlight Lib's description: an emoji right after a bare "&".
        let emoji = "Tips &abcd\u{1f600}\u{1f600}x"; // byte 10 is inside the 2nd emoji
        assert_eq!(decode_entities(emoji), emoji);
        assert_eq!(decode_entities("&\u{1f600}&amp;"), "&\u{1f600}&");
    }

    #[test]
    fn attrs_and_urls() {
        assert_eq!(attr("img data-src=\"a\" src='b'", "src").as_deref(), Some("b"));
        assert_eq!(abs_url("/minecraft/mc-mods/jei").as_deref(), Some("https://www.curseforge.com/minecraft/mc-mods/jei"));
        assert_eq!(abs_url("#top"), None);
        assert_eq!(abs_url("javascript:void(0)"), None);
        assert_eq!(font_px("color:#fff; font-size: 14pt"), Some(18));
    }

    #[test]
    fn bare_urls_become_links() {
        let md = to_markdown(&parse("<p>https://github.com/a/b/blob/master/CHANGELOG.md#1110</p>"));
        assert_eq!(
            md,
            r"[https://github.com/a/b/blob/master/CHANGELOG.md\#1110](<https://github.com/a/b/blob/master/CHANGELOG.md#1110>)"
        );
        assert_eq!(
            bare_urls("see (https://x.io/a_(b)), ok."),
            [("see (", false), ("https://x.io/a_(b)", true), ("), ok.", false)]
        );
        assert_eq!(bare_urls("just https:// text"), [("just https://", false), (" text", false)]);
    }

    #[test]
    fn shortcodes_become_emoji_outside_code() {
        let b = parse("<h2>:sparkles: New Features</h2><p><code>:bug:</code> :bug: fixed</p>");
        assert_eq!(b[0].spans[0].text, "✨ New Features");
        let p: Vec<&str> = b[1].spans.iter().map(|s| s.text.as_str()).collect();
        assert_eq!(p, [":bug:", " 🐛 fixed"]);
        assert!(to_markdown(&parse_markdown("## :wrench: Chores")).contains("🔧 Chores"));
    }

    /// Enchantment Outlines on CurseForge: the author's HTML shows escaped
    /// in its Markdown, with badge widths like "150.775" and "750/".
    #[test]
    fn escaped_html_reads_as_tags() {
        let html = concat!(
            "&lt;center&gt;<a href=\"https://www.curseforge.com/minecraft/texture-packs/x\"> <img src=\"https://a/1.png\" width=\"150.775\"> </a>",
            " <a href=\"/linkout?remoteUrl=https%253a%252f%252fmodrinth.com%252fmod%252fsodium\"> <img src=\"https://a/2.png\" width=\"207.2\"> </a>&lt;/center&gt;\n",
            "<p><img src=\"https://a/3.png\" width=\"750/\"></p>\n",
            "<p>&lt;details&gt; &lt;summary&gt;Accessibility&lt;/summary&gt; [Sodium Compatible](<a href=\"/linkout?remoteUrl=https%253a%252f%252fmodrinth.com%252fmod%252fsodium\" rel=\"nofollow\">https://modrinth.com/mod/sodium</a>) more</p>",
            "<p><code>&lt;center&gt;</code> stays</p>",
        );
        let b = parse(html);
        // All but the code line at the end.
        let all = to_markdown(&b[..b.len() - 1]);
        assert!(!all.contains("center"), "{all}");
        assert!(!all.contains("details"), "{all}");
        let badges = match &to_segments(&b)[0] {
            Segment::Badges(b) => b.clone(),
            s => panic!("{s:?}"),
        };
        assert_eq!(badges.iter().map(|b| b.width).collect::<Vec<_>>(), [Some(151), Some(207)]);
        assert_eq!(badges[1].link.as_deref(), Some("https://modrinth.com/mod/sodium"));
        assert!(b.iter().any(|b| b.spans.iter().any(|s| s.width == Some(750))));
        // The leftover Markdown link is the link, named as the author wrote.
        let link = b.iter().flat_map(|b| &b.spans).find(|s| s.text == "Sodium Compatible").unwrap();
        assert_eq!(link.link.as_deref(), Some("https://modrinth.com/mod/sodium"));
        assert!(all.contains("Accessibility"));
        // Code keeps what it says.
        assert!(b.iter().flat_map(|b| &b.spans).any(|s| s.code && s.text == "<center>"));
    }

    #[test]
    fn sizes_read_from_attributes() {
        assert_eq!(px_size("48"), Some(48));
        assert_eq!(px_size("48px"), Some(48));
        assert_eq!(px_size("150.775"), Some(151));
        assert_eq!(px_size("750/"), Some(750));
        assert_eq!(px_size("50%"), None);
        assert_eq!(px_size("0"), None);
        assert_eq!(style_px("border:0; width: 120px", "width"), Some(120));
    }

    /// Glowing Glints on Modrinth: badges sized by height only, in HTML
    /// inside Markdown.
    #[test]
    fn height_only_badges() {
        let md = "<p align=\"center\">\n  <a href=\"https://modrinth.com/mod/sodium\">\n    <img src=\"https://a/s_b*c.png\" height=\"48\">\n  </a>\n  <a href=\"https://modrinth.com/resourcepack/x\">\n    <img src=\"https://a/m.png\" height=\"48\">\n  </a>\n</p>\n\n<p align=\"center\">\n  <img src=\"https://a/one.png\" height=\"64\"/>\n</p>\n\n<details>\n<summary>Credits</summary>\n\n- Vanilla Tweaks: https://vanillatweaks.net/\n\n</details>";
        let b = parse_markdown(md);
        let segs = to_segments(&b);
        let Segment::Badges(row) = &segs[0] else { panic!("{segs:?}") };
        assert_eq!(row.len(), 2);
        assert_eq!(row[0].height, Some(48));
        // An address's `*` or `_` isn't emphasis.
        assert_eq!(row[0].url, "https://a/s_b*c.png");
        assert_eq!(row[0].link.as_deref(), Some("https://modrinth.com/mod/sodium"));
        let Segment::Badges(one) = &segs[1] else { panic!("{segs:?}") };
        assert_eq!(one[0].height, Some(64));
        let rest = to_markdown(&b);
        assert!(rest.contains("**Credits**") && !rest.contains("details"), "{rest}");
    }

    /// Fresh Animations on Modrinth opens with ```text``` (inline code in
    /// three backticks), which used to open a code block that swallowed the
    /// banner, the images and the intro, and turned the real fenced list
    /// further down into plain text.
    #[test]
    fn triple_backtick_inline_code_is_not_a_fence() {
        let md = "<center>

```Early access versions are available on Ko-fi```<br>
[<img src=\"https://imgur.com/a.png\" alt=\"Early Access button\" height=\"57\"/>](https://ko-fi.com/freshlx/posts) 
[<img src=\"https://imgur.com/b.png\" alt=\"Early Access button\" height=\"57\"/>](https://www.patreon.com/cw/FreshLX) 

---

# <img src=\"https://imgur.com/c.png\" alt=\"Fresh Animations\" width=\"550\"/>

Fresh Animations is a work in progress resource pack.    
<br>

</center>

<details>
  <summary>Animated mobs list</summary>


```
Version 1.0:
Villager, Iron Golem
```

</details>
";
        let b = parse_markdown(md);
        let codes: Vec<String> = b
            .iter()
            .filter(|b| b.kind == Kind::Code)
            .map(|b| b.spans.iter().map(|s| s.text.as_str()).collect())
            .collect();
        // Only the fence the author wrote is a code block.
        assert_eq!(codes, vec!["Version 1.0:
Villager, Iron Golem
".to_string()], "{b:?}");
        let all: String = b.iter().flat_map(|b| b.spans.iter()).map(|s| s.text.as_str()).collect();
        assert!(!all.contains("<img") && !all.contains("<center") && !all.contains("<details") && !all.contains("<br"), "{all}");
        assert!(all.contains("Early access versions") && all.contains("work in progress"), "{all}");
        // Images in links keep their link; the heading image is an image.
        let linked: Vec<_> = b.iter().flat_map(|b| b.spans.iter()).filter_map(|s| s.image.as_ref().zip(s.link.as_ref())).collect();
        assert_eq!(linked.len(), 2, "{b:?}");
        assert!(b.iter().flat_map(|b| b.spans.iter()).any(|s| s.image.as_deref() == Some("https://imgur.com/c.png")));
        assert!(b.iter().any(|b| b.kind == Kind::Rule), "{b:?}");
        // Inline code in other spellings.
        let b = parse_markdown("use `a` and ``b ` c`` and ```d```, not ``e");
        let code: Vec<&str> = b[0].spans.iter().filter(|s| s.code).map(|s| s.text.as_str()).collect();
        assert_eq!(code, vec!["a", "b ` c", "d"], "{b:?}");
    }

    #[test]
    fn removed_embed_is_its_video() {
        let b = parse(concat!(
            "<p><span><span class=\"embed-removed\"> Embed Removed: <a href=\"https://elerium.curseforge.com/linkout?remoteUrl=",
            "https%3a%2f%2fwww.youtube-nocookie.com%2fembed%2fgEnrM4tDtmM\">https://www.youtube-nocookie.com/embed/gEnrM4tDtmM</a> </span></span> after</p>"
        ));
        assert!(matches!(&b[0].kind, Kind::Video(v) if v.url == "https://www.youtube.com/watch?v=gEnrM4tDtmM"), "{b:?}");
        assert!(!to_markdown(&b).contains("Embed Removed"));
        assert!(to_markdown(&b).contains("after"));
    }

    /// Every way a description reaches a view, so a test drives them all.
    fn render_all(src: &str) -> Vec<Block> {
        let mut last = Vec::new();
        for b in [parse(src), parse_markdown(src), parse_changelog(src), parse_markdown_changelog(src)] {
            let _ = to_segments(&b);
            let _ = to_markdown(&b);
            let _ = images(&b);
            last = b;
        }
        let _ = advice([src]);
        let _ = restore_breaks(src);
        last
    }

    /// Text a player reads: everything outside code, images aside.
    fn visible(blocks: &[Block]) -> String {
        let mut out = String::new();
        let mut add = |spans: &[Span]| {
            for s in spans.iter().filter(|s| !s.code && s.image.is_none()) {
                out.push_str(&s.text);
                out.push('\n');
            }
        };
        for b in blocks {
            match &b.kind {
                Kind::Code => {}
                Kind::Row(cells) => cells.iter().for_each(|c| add(c)),
                _ => add(&b.spans),
            }
        }
        out
    }

    /// A small deterministic random sequence (xorshift), so a failure
    /// replays.
    struct Rng(u64);
    impl Rng {
        fn next(&mut self) -> u64 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            self.0
        }
        fn below(&mut self, n: usize) -> usize {
            (self.next() % n as u64) as usize
        }
        fn pick<'a>(&mut self, from: &[&'a str]) -> &'a str {
            from[self.below(from.len())]
        }
    }

    /// Bits of HTML and Markdown, well-formed and not, that descriptions
    /// are made of.
    const PIECES: &[&str] = &[
        "<p>", "</p>", "<div class=\"spoiler\">", "</div>", "<center>", "</center>", "<br>", "<br/>", "<b>", "</b>",
        "<strong>", "</strong>", "<i>", "</i>", "<em>", "</em>", "<del>", "</del>", "<code>", "</code>", "<pre>",
        "</pre>", "<ul>", "</ul>", "<ol>", "</ol>", "<li>", "</li>", "<h1>", "</h1>", "<h3>", "</h3>", "<table>",
        "</table>", "<tr>", "</tr>", "<td>", "</td>", "<th>", "<details>", "<summary>", "</summary>", "</details>",
        "<a href=\"https://x.y/a_b*c\">", "<a href=\"/linkout?remoteUrl=https%253a%252f%252fx.y\">", "<a href=",
        "</a>", "<img src=\"https://x.y/i.png\">", "<img src=\"https://x.y/b.png\" width=\"0\" height=\"99999999999\">",
        "<img src=\"//x.y/c.gif\" style=\"width: 120px\" height=\"48\">", "<img alt=\"no src\">",
        "<iframe src=\"https://www.youtube.com/embed/abcDEF12345\">", "</iframe>", "<video src=\"https://x.y/v.mp4\">",
        "<source src=\"https://x.y/w.webm\">", "</video>", "<span style=\"font-size: 24px\">", "<span class=\"embed-removed\">",
        "</span>", "<script>", "</script>", "<style>", "</style>", "<!--", "-->", "<!-- a > b -->", "<", ">", "</", "<3",
        "a < b", "&", "&amp;", "&lt;", "&gt;", "&lt;center&gt;", "&lt;img src=\"https://x.y/e.png\"&gt;", "&#x1F600;",
        "&#99999999;", "&#xD800;", "&eacute;", "&nbsp;", "&;", "*", "**", "***", "_", "__", "~~", "`", "``", "```",
        "```rust\n", "\n```\n", "[", "]", "](", ")", "![", "[x](https://x.y)", "![a](https://x.y/m.png)",
        "[![b](https://x.y/n.png)](https://youtu.be/abcDEF12345)", "[t][1]", "[1]: https://x.y/ref", "<https://x.y/auto>",
        "|", "| a | b |\n", "|---|---|\n", "\n", "\n\n", "  \n", "# ", "## ", "####### ", "- ", "* ", "1. ", "> ",
        "    ", "---\n", "  - ", " ", "word", "Pok\u{e9}mon", "\u{6a21}\u{7ec4}", "\u{1F600}", "\u{200b}", "e\u{301}",
        "\u{feff}", ":sparkles:", ":", "https://example.com/a_(b)", "http://", "1.21.1", "#", "\\", "\u{a0}",
    ];

    /// Random and hostile input must never crash the renderer: a crash in
    /// a description took the whole app down.
    #[test]
    fn random_documents_render_without_panicking() {
        let mut rng = Rng(0x9E37_79B9_7F4A_7C15);
        for _ in 0..3000 {
            let n = rng.below(60);
            let doc: String = (0..n).map(|_| rng.pick(PIECES)).collect();
            render_all(&doc);
            // Cut anywhere, as a download cap or a trim would.
            let cut = (0..=doc.len()).filter(|&i| doc.is_char_boundary(i)).nth(rng.below(doc.len() + 1)).unwrap_or(0);
            render_all(&doc[..cut]);
        }
        // Random bytes as text.
        for _ in 0..500 {
            let bytes: Vec<u8> = (0..rng.below(200)).map(|_| rng.next() as u8).collect();
            render_all(&String::from_utf8_lossy(&bytes));
        }
    }

    /// Inputs a parser that recurses or rescans per character would choke
    /// on. Each must finish quickly, keep list depth small enough for the
    /// Markdown view, and not crash.
    #[test]
    fn deeply_nested_and_huge_inputs_render() {
        let start = std::time::Instant::now();
        let deep_list = "<ul><li>a".repeat(3000);
        let b = render_all(&deep_list);
        assert!(b.iter().all(|b| !matches!(b.kind, Kind::Bullet(d) if d as usize > MAX_LIST_DEPTH)), "{:?}", &b[..3]);
        let md = to_markdown(&parse(&deep_list));
        assert!(md.lines().all(|l| l.len() - l.trim_start().len() <= MAX_LIST_DEPTH * 2), "too deep");
        let md_list: String = (0..2000).map(|i| format!("{}- item\n", " ".repeat(i * 2))).collect();
        assert!(parse_markdown(&md_list).iter().all(|b| !matches!(b.kind, Kind::Bullet(d) if d as usize > MAX_LIST_DEPTH)));
        render_all(&"<div>".repeat(20_000));
        render_all(&"<details><summary>s</summary>".repeat(5000));
        render_all(&"[".repeat(20_000));
        render_all(&"[[[[x](https://a)](https://b)](https://c)](https://d)".repeat(200));
        render_all(&format!("{}x{}", "[".repeat(500), "](https://a)".repeat(500)));
        render_all(&"* ".repeat(50_000));
        render_all(&"_a ".repeat(30_000));
        render_all(&"~~".repeat(30_000));
        render_all(&"<".repeat(30_000));
        render_all(&"<a".repeat(30_000));
        render_all(&"&lt;".repeat(30_000));
        render_all(&"`".repeat(30_000));
        render_all(&"| a ".repeat(20_000));
        render_all(&"# x ".repeat(20_000));
        render_all(&"x".repeat(1_000_000));
        render_all(&"\u{6a21}".repeat(200_000));
        assert!(start.elapsed() < std::time::Duration::from_secs(60), "took {:?}", start.elapsed());
    }

    #[test]
    fn lone_angle_brackets_are_text() {
        // A `<` at the very end crashed; one before text swallowed it up to
        // the next `>` (Sodium's "(for MC <1.19), to optimize the other
        // parts" lost everything after the `<`).
        for doc in ["<", "a <", "x\u{e9}<", "<\u{e9}", "\u{6a21}<"] {
            render_all(doc);
        }
        let b = parse_markdown("Phosphor (for MC <1.19), to optimize the other parts of your game. **Done** a < b <3");
        let t = visible(&b);
        assert!(t.contains("(for MC <1.19), to optimize the other parts of your game."), "{t}");
        assert!(t.contains("a < b <3"), "{t}");
        assert!(b[0].spans.iter().any(|s| s.bold && s.text == "Done"), "{b:?}");
        // Comments end at `-->`, whatever they hold.
        let b = parse("<p><!-- a > b --> kept</p>");
        assert_eq!(visible(&b).trim(), "kept");
    }

    #[test]
    fn markdown_autolinks_keep_their_address() {
        // Touhou Little Maid's credits: two links vanished.
        let b = parse_markdown("- LittleMaid PEKO Sound: <https://booth.pm/ja/items/1903163>\n- Gomoku AI: <https://github.com/anlingyi/xechat-idea>");
        assert_eq!(b.len(), 2);
        let s = b[0].spans.iter().find(|s| s.link.is_some()).expect("a link");
        assert_eq!(s.link.as_deref(), Some("https://booth.pm/ja/items/1903163"));
        assert_eq!(s.text, "https://booth.pm/ja/items/1903163");
        assert!(visible(&b).contains("github.com/anlingyi/xechat-idea"));
    }

    #[test]
    fn markdown_reference_links() {
        // Fabulously Optimized writes every link this way.
        let md = "By using this modpack, [you agree to the disclaimers][16].\nSee [the wiki][] or [Docs].\n\n[16]: https://wiki.download.fo/disclaimers\n  [The Wiki]: <https://wiki.download.fo> \"Wiki\"\n[docs]: /docs\n\n[1]: Fixed a crash";
        let b = parse_markdown(md);
        let links: Vec<(&str, &str)> =
            b.iter().flat_map(|b| b.spans.iter()).filter_map(|s| Some((s.text.as_str(), s.link.as_deref()?))).collect();
        assert_eq!(
            links,
            [
                ("you agree to the disclaimers", "https://wiki.download.fo/disclaimers"),
                ("the wiki", "https://wiki.download.fo"),
                ("Docs", "https://www.curseforge.com/docs"),
            ],
            "{b:?}"
        );
        let t = visible(&b);
        // The definitions show nothing; a line that isn't one stays.
        assert!(!t.contains("wiki.download.fo") && !t.contains("[16]") && t.contains("[1]: Fixed a crash"), "{t}");
        // Without definitions, brackets are text.
        assert!(visible(&parse_markdown("Click the [+] button, [x][y].")).contains("Click the [+] button, [x][y]."));
    }

    #[test]
    fn markdown_emphasis_follows_word_edges() {
        let b = parse_markdown("Check your _Video Settings_ screen, not snake_case_name or 2 * 3 * 4. *Note*");
        let em: Vec<&str> = b[0].spans.iter().filter(|s| s.italic).map(|s| s.text.as_str()).collect();
        assert_eq!(em, ["Video Settings", "Note"], "{b:?}");
        assert!(visible(&b).contains("snake_case_name or 2 * 3 * 4."), "{b:?}");
        // A lone `*` (a footnote mark) doesn't slant the rest.
        let b = parse_markdown("Requires Fabric API* and more text");
        assert!(b[0].spans.iter().all(|s| !s.italic), "{b:?}");
        // Bold and italic together, either marker.
        let b = parse_markdown("***both*** and __bold__");
        assert!(b[0].spans.iter().any(|s| s.bold && s.italic && s.text == "both"), "{b:?}");
        assert!(b[0].spans.iter().any(|s| s.bold && !s.italic && s.text == "bold"), "{b:?}");
    }

    #[test]
    fn strikethrough_in_markdown_and_html() {
        // Stellarity: "~~I honestly don't remember why I changed it.~~"
        let b = parse_markdown("Endermen drop Chorus Fruit. ~~I honestly don't remember why.~~ Done, ~~ alone.");
        let struck: Vec<&str> = b[0].spans.iter().filter(|s| s.strike).map(|s| s.text.as_str()).collect();
        assert_eq!(struck, ["I honestly don't remember why."], "{b:?}");
        assert!(!visible(&b).contains("~~I"), "{b:?}");
        assert!(to_markdown(&b).contains("~~I honestly don't remember why.~~"), "{}", to_markdown(&b));
        let b = parse("<p><del>old</del> <s>gone</s> <strike>x</strike> new</p>");
        let struck: Vec<&str> = b[0].spans.iter().filter(|s| s.strike).map(|s| s.text.as_str()).collect();
        assert_eq!(struck, ["old", "gone", "x"], "{b:?}");
        assert!(b[0].spans.iter().any(|s| !s.strike && s.text.contains("new")));
    }

    #[test]
    fn image_sizes_are_capped() {
        let b = parse("<p><img src=\"https://x/a.png\" width=\"9999999999\" height=\"0\"></p>");
        assert_eq!(b[0].spans[0].width, Some(MAX_IMAGE_PX));
        assert_eq!(b[0].spans[0].height, None);
    }

    /// Real descriptions (trimmed) from CurseForge (`cf-*.html`) and
    /// Modrinth (`mr-*.md`), fetched as Hopper fetches them: none may show
    /// markup, lose an image, or crash.
    #[test]
    fn real_descriptions_show_no_markup() {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/richtext_fixtures/descriptions");
        let mut seen = 0;
        let tag = regex::Regex::new(r"(?i)</?(p|div|img|a|center|details|summary|span|br|table|tr|td|ul|ol|li|h[1-6]|iframe|b|strong|em|i|code|pre)\b[^>]*>").unwrap();
        let src_img = regex::Regex::new(r#"(?i)<img\b[^>]*?\ssrc=(?:"(https?://[^"]+)"|'(https?://[^']+)')|!\[[^\]]*\]\((https?://[^) ]+)"#).unwrap();
        for e in std::fs::read_dir(&dir).unwrap() {
            let p = e.unwrap().path();
            let name = p.file_name().unwrap().to_string_lossy().to_string();
            let src = std::fs::read_to_string(&p).unwrap();
            let blocks = if name.ends_with(".html") { parse(&src) } else { parse_markdown(&src) };
            render_all(&src);
            let t = visible(&blocks);
            assert!(!tag.is_match(&t), "{name}: markup shows: {:?}", tag.find(&t).map(|m| m.as_str()));
            for mark in ["](http", "![", "**", "~~", "&amp;", "&lt;", "&gt;", "&nbsp;", "&quot;", "&#"] {
                // Touhou Little Maid's CurseForge page itself holds "&amp;gt;".
                if name == "cf-touhou-little-maid.html" && mark == "&gt;" {
                    continue;
                }
                assert!(!t.contains(mark), "{name}: {mark:?} shows in {}", &t[t.find(mark).unwrap().saturating_sub(80)..]);
            }
            let shown: Vec<String> = images(&blocks).iter().map(|k| crate::imgcache::split_width(k).0.to_string()).collect();
            for c in src_img.captures_iter(&src) {
                let url = c.get(1).or(c.get(2)).or(c.get(3)).unwrap().as_str().replace("&amp;", "&");
                assert!(shown.iter().any(|s| *s == url), "{name}: image lost: {url}");
            }
            seen += 1;
        }
        assert!(seen >= 40, "{seen} fixtures");
    }

    /// What `to_markdown` writes must read back as the same text and styles,
    /// both in a Markdown viewer and in [`parse_markdown`] (update lists
    /// are trimmed that way).
    #[test]
    fn to_markdown_reads_back_the_same() {
        let pages = [
            // Bold punctuation next to a letter has no valid markers.
            "<p><b>Block API:</b>A set and <b>done!</b>Next, <i>Yes,</i>or no</p>",
            // Neighbours with one style share a pair of markers.
            "<p><b>Put the .zip in</b> <b><code>/saves</code></b> <b>now</b></p>",
            // An italic sentence ending in a bold phrase, no space between.
            "<p><i>Current values, restore </i><b><i>all of them</i></b><i>.</i></p>",
            "<p><b>one </b><i>two</i> <b><i>three</i> four</b></p>",
            // `!` before a link must not make a picture.
            "<p>Great<b>!</b><a href=\"https://x.y/z\">link</a> and wow!<a href=\"https://x.y/z\">two</a></p>",
            // Text that looks like an entity stays text.
            "<p>-&amp;gt; and &amp;amp;t=1</p>",
            // A small picture stays in its line.
            "<p>Requires <a href=\"https://c.x/g\"><img src=\"https://m.x/a.png\" width=\"16\"></a> <a href=\"https://c.x/g\">Glitch</a> now</p>",
            // A link address with parentheses.
            "<p><a href=\"https://en.wikipedia.org/wiki/Rust_(language)\">Rust</a> and (<a href=\"https://x.y/a?b=(1)\">b</a>)</p>",
        ];
        for html in pages {
            let a = parse(html);
            let md = to_markdown(&a);
            let b = parse_markdown(&md);
            assert_eq!(a.len(), b.len(), "{html}\n{md}\n{a:?}\n{b:?}");
            let (ta, tb): (String, String) = (a.iter().map(text).collect(), b.iter().map(text).collect());
            assert_eq!(ta.split_whitespace().collect::<String>(), tb.split_whitespace().collect::<String>(), "{html}\n{md}");
        }
    }

    #[test]
    fn to_markdown_keeps_markers_valid() {
        let md = |html: &str| to_markdown(&parse(html));
        // Punctuation leaves the markers; neighbours share one pair.
        assert_eq!(md("<p><b>Block API:</b>A set</p>"), "**Block API**:A set");
        assert_eq!(md("<p><b>Block API:</b> A set</p>"), "**Block API:** A set");
        assert_eq!(md("<p><b>Put in</b> <b><code>/x</code></b> <b>now</b></p>"), "**Put in `/x` now**");
        assert_eq!(md("<p><b>Wow!</b>Next</p>"), "**Wow**!Next");
        // Nested styles that start together, and one that ends a sentence.
        assert_eq!(md("<p><i>soft </i><b><i>loud</i></b></p>"), "*soft **loud***");
        // `!` before a link stays text.
        assert_eq!(md("<p>wow!<a href=\"https://x.y/\">go</a></p>"), "wow\\![go](<https://x.y/>)");
        // An entity typed as text stays text.
        assert_eq!(md("<p>a &amp;gt; b &amp; c</p>"), "a \\&gt; b & c");
    }

    #[test]
    fn link_destinations_may_hold_parentheses_and_titles() {
        let url = |md: &str| parse_markdown(md).iter().flat_map(|b| b.spans.clone()).find_map(|s| s.link);
        assert_eq!(url("[a](<https://x.y/p_(q)>)").as_deref(), Some("https://x.y/p_(q)"));
        assert_eq!(url("[a](https://x.y/p_(q)) tail").as_deref(), Some("https://x.y/p_(q)"));
        assert_eq!(url("[a](https://x.y/ \"a title (x)\")").as_deref(), Some("https://x.y/"));
        assert_eq!(url("[a](<https://x.y/a b?c=1&d=2>)").as_deref(), Some("https://x.y/a b?c=1&d=2"));
        assert_eq!(url("see (a [b](https://x.y/) c)").as_deref(), Some("https://x.y/"));
        // A width kept with a picture makes it a small inline one again.
        let b = parse_markdown("Needs ![G](<https://x.y/i.png#w=16>) now");
        assert_eq!(b.len(), 1, "{b:?}");
        assert_eq!(b[0].spans.iter().find(|s| s.image.is_some()).and_then(|s| s.width), Some(16));
    }
}
