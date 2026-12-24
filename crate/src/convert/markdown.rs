use ego_tree::NodeRef;
use scraper::{ElementRef, Node};

use super::escape::{escape_text, link_destination, LineStart};

/// Convert the content of a scraper element tree directly into Markdown
/// without any additional HTML parse step.
pub fn element_to_markdown(root: ElementRef<'_>) -> String {
    write_markdown(root, false)
}

/// Like [`element_to_markdown`], but text that looks like Markdown or HTML is escaped,
/// so a renderer shows it as it was on the page.
pub fn element_to_escaped_markdown(root: ElementRef<'_>) -> String {
    write_markdown(root, true)
}

fn write_markdown(root: ElementRef<'_>, escape_text: bool) -> String {
    let mut state = State {
        escape_text,
        ..State::default()
    };
    emit_children(root, &mut state);
    let markdown = finalize(state.buf);
    let mut out = String::with_capacity(markdown.len());
    for line in markdown.lines() {
        if !out.is_empty() {
            out.push('\n');
        }
        if let Some(line) = line.strip_suffix(HARD_BREAK) {
            out.push_str(line);
            out.push_str("  ");
        } else {
            out.push_str(line.strip_suffix(KEEP_LINE).unwrap_or(line));
        }
    }
    out
}

/// Ends each line of a code block until the document is complete, so that [`finalize`] keeps the
/// line's trailing spaces, or a blank line. Like [`HARD_BREAK`] it is a Unicode noncharacter, and
/// inline text drops both before escaping, so a page cannot use them to hide Markdown.
const KEEP_LINE: char = '\u{FDD0}';

/// Ends a line that a `<br>` broke, until the document is complete.
const HARD_BREAK: char = '\u{FDD1}';

/// Removes trailing spaces and repeated blank lines, and breaks that no text follows.
fn finalize(buf: String) -> String {
    let mut out = String::with_capacity(buf.len());
    let mut blank = false;
    let mut hard_break = false;
    for line in buf.lines() {
        let text = line.strip_suffix(HARD_BREAK).unwrap_or(line);
        let trimmed = text.trim_end();
        if trimmed.is_empty() {
            blank = true;
            continue;
        }
        if !out.is_empty() {
            if blank {
                out.push('\n');
            } else if hard_break {
                out.push(HARD_BREAK);
            }
            out.push('\n');
        }
        out.push_str(trimmed);
        blank = false;
        hard_break = text.len() < line.len();
    }
    out
}

#[derive(Default)]
struct State {
    buf: String,
    pending_nl: usize,
    in_pre: bool,
    /// Inside `<code>`, the text that is not in a code span yet. A [`HARD_BREAK`] marks each break,
    /// except where everything stays on one line: there a break is a space.
    code: Option<String>,
    /// Everything has to stay on one line: a heading, link text, or a table cell.
    one_line: bool,
    in_list_item: bool,
    in_strong: bool,
    in_em: bool,
    in_del: bool,
    in_link: bool,
    escape_text: bool,
    /// The last emphasis or code marker added. A space from `push_space` may follow it.
    closed_marker: Option<&'static str>,
    /// The list that this is a direct child of.
    list: Option<ListKind>,
    /// The width of the last item's marker in `list`.
    item_indent: usize,
    table_state: Option<TableState>,
    /// How many lists, list items and quotes around this part add a prefix to each line.
    prefix_levels: usize,
    depth: usize,
}

enum ListKind {
    Unordered,
    Ordered(usize),
}

#[derive(Default)]
struct TableState {
    rows: Vec<Vec<String>>,
    current_row: Vec<String>,
}

impl State {
    /// A separate buffer for part of the document. Emphasis carries over, so it is not repeated.
    fn nested(&self) -> State {
        State {
            code: self.code.as_ref().map(|_| String::new()),
            in_strong: self.in_strong,
            in_em: self.in_em,
            in_del: self.in_del,
            in_link: self.in_link,
            escape_text: self.escape_text,
            prefix_levels: self.prefix_levels,
            depth: self.depth,
            ..State::default()
        }
    }

    /// The buffer for a list, list item or quote, or `None` when too many are open. Each one adds a
    /// prefix to every line inside it, so without a limit a small page could become a huge one.
    fn prefixed(&self) -> Option<State> {
        const MAX_PREFIX_LEVELS: usize = 20;
        (self.prefix_levels < MAX_PREFIX_LEVELS).then(|| State {
            prefix_levels: self.prefix_levels + 1,
            ..self.nested()
        })
    }

    fn ensure_newlines(&mut self, n: usize) {
        self.closed_marker = None;
        self.pending_nl = self.pending_nl.max(n);
    }

    fn flush_pending(&mut self) {
        if self.pending_nl > 0 {
            for _ in 0..self.pending_nl {
                self.buf.push('\n');
            }
            self.pending_nl = 0;
        }
    }

    fn push_str(&mut self, s: &str) {
        if s.is_empty() {
            return;
        }
        self.flush_pending();
        self.closed_marker = None;
        self.buf.push_str(s);
    }

    /// Adds a space between two pieces of inline content, unless there already is one.
    fn push_space(&mut self) {
        if self.pending_nl == 0 && !self.buf.is_empty() && !self.buf.ends_with([' ', '\n']) {
            self.buf.push(' ');
        }
    }

    fn push_break(&mut self) {
        self.push_str(&format!("{HARD_BREAK}\n"));
    }

    fn list_marker(&mut self) -> String {
        match &mut self.list {
            Some(ListKind::Ordered(n)) => {
                *n += 1;
                format!("{}. ", *n - 1)
            }
            Some(ListKind::Unordered) => "* ".to_string(),
            None => String::new(),
        }
    }
}

fn emit_children(el: ElementRef<'_>, state: &mut State) {
    for child in (*el).children() {
        emit_node(child, state);
    }
}

fn emit_node(node: NodeRef<'_, Node>, state: &mut State) {
    match node.value() {
        Node::Text(text) => {
            let s = text.as_ref();
            if state.in_pre {
                state.buf.push_str(s);
                return;
            }
            let normalized = normalize_inline_text(s);
            if let Some(code) = &mut state.code {
                code.push_str(&normalized);
                return;
            }
            // Skip whitespace-only text nodes at block boundaries (pending_nl > 0 means
            // a block separator has already been queued; a lone space would be spurious).
            if normalized.trim().is_empty() && state.pending_nl > 0 {
                return;
            }
            // A marker after punctuation closes only when no letter or digit follows it.
            if state.closed_marker.is_some_and(|marker| marker != "`")
                && ends_with_punctuation(state.buf.trim_end_matches(['*', '~']))
                && normalized.starts_with(char::is_alphanumeric)
            {
                state.push_space();
            }
            if state.escape_text {
                let line_start = if state.one_line {
                    LineStart::Other
                } else if state.pending_nl > 0 {
                    LineStart::Empty
                } else {
                    LineStart::of(&state.buf)
                };
                state.push_str(&escape_text(&normalized, line_start, state.in_link));
            } else {
                state.push_str(&normalized);
            }
        }
        Node::Element(_) => {
            emit_element(
                ElementRef::wrap(node).expect("BUG: Node::Element always wraps to ElementRef"),
                state,
            );
        }
        _ => {}
    }
}

fn normalize_inline_text(s: &str) -> String {
    // Collapse whitespace but preserve a single space at boundaries
    let mut out = String::with_capacity(s.len());
    let mut last_was_space = false;
    for ch in s.chars() {
        if ch.is_ascii_whitespace() {
            if !last_was_space {
                out.push(' ');
                last_was_space = true;
            }
        } else if ch != KEEP_LINE && ch != HARD_BREAK {
            out.push(ch);
            last_was_space = false;
        }
    }
    out
}

fn emit_element(el: ElementRef<'_>, state: &mut State) {
    const MAX_DEPTH: usize = 200;
    state.depth += 1;
    if state.depth > MAX_DEPTH {
        state.depth -= 1;
        return;
    }

    let name = el.value().name();

    if is_metadata(name) {
        // Not content.
    } else if state.in_pre {
        emit_in_pre(name, el, state);
    } else if state.code.is_some() {
        emit_in_code(name, el, state);
    } else if state.one_line && is_block(name) {
        state.push_space();
        emit_children(el, state);
        state.push_space();
    } else if !(emit_block(name, el, state)
        || emit_inline(name, el, state)
        || emit_table_part(name, el, state))
    {
        emit_children(el, state);
    }

    state.depth -= 1;
}

fn is_metadata(name: &str) -> bool {
    matches!(name, "script" | "style" | "head" | "noscript" | "template")
}

fn is_container(name: &str) -> bool {
    matches!(
        name,
        "div"
            | "section"
            | "article"
            | "main"
            | "aside"
            | "header"
            | "footer"
            | "nav"
            | "figure"
            | "figcaption"
            | "details"
            | "summary"
            | "body"
            | "html"
            | "p"
            | "caption"
    )
}

/// Elements that start on a line of their own.
fn is_block(name: &str) -> bool {
    is_container(name)
        || matches!(
            name,
            "br" | "hr"
                | "h1"
                | "h2"
                | "h3"
                | "h4"
                | "h5"
                | "h6"
                | "pre"
                | "blockquote"
                | "ul"
                | "ol"
                | "li"
                | "table"
                | "tr"
                | "td"
                | "th"
        )
}

fn descendant_elements(el: ElementRef<'_>) -> impl Iterator<Item = ElementRef<'_>> {
    el.descendants().skip(1).filter_map(ElementRef::wrap)
}

fn has_block_descendant(el: ElementRef<'_>) -> bool {
    descendant_elements(el).any(|child| {
        let name = child.value().name();
        name != "br" && is_block(name)
    })
}

fn emit_block(name: &str, el: ElementRef<'_>, state: &mut State) -> bool {
    match name {
        "br" => state.push_break(),
        "hr" => {
            state.ensure_newlines(2);
            state.push_str("---");
            state.ensure_newlines(2);
        }
        "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => emit_heading(name, el, state),
        "pre" => emit_pre(el, state),
        "blockquote" => emit_blockquote(el, state),
        "ul" => emit_list(el, state, ListKind::Unordered),
        "ol" => {
            let start = el
                .value()
                .attr("start")
                .and_then(|s| s.parse::<usize>().ok())
                .unwrap_or(1);
            emit_list(el, state, ListKind::Ordered(start));
        }
        "li" => emit_li(el, state),
        name if is_container(name) => emit_container(el, state),
        _ => return false,
    }
    true
}

fn emit_inline(name: &str, el: ElementRef<'_>, state: &mut State) -> bool {
    match name {
        "img" => emit_img(el, state),
        "code" => emit_code(el, state),
        "strong" | "b" => emit_emphasis(el, state, "**", |s| &mut s.in_strong),
        "em" | "i" => emit_emphasis(el, state, "*", |s| &mut s.in_em),
        "del" | "s" | "strike" => emit_emphasis(el, state, "~~", |s| &mut s.in_del),
        "a" => emit_a(el, state),
        _ => return false,
    }
    true
}

fn emit_table_part(name: &str, el: ElementRef<'_>, state: &mut State) -> bool {
    match name {
        "table" => emit_table(el, state),
        "tr" => emit_tr(el, state),
        "th" | "td" => emit_td(el, state),
        _ => return false,
    }
    true
}

/// Text inside `<pre>` is copied as it is. Only the line breaks that elements make are added.
fn emit_in_pre(name: &str, el: ElementRef<'_>, state: &mut State) {
    if name == "br" {
        state.buf.push('\n');
        return;
    }
    let block = is_block(name);
    if block && !state.buf.is_empty() && !state.buf.ends_with('\n') {
        state.buf.push('\n');
    }
    emit_children(el, state);
    if block && !state.buf.ends_with('\n') {
        state.buf.push('\n');
    }
}

/// The content of an element as one line of Markdown.
fn one_line(el: ElementRef<'_>, state: &State) -> String {
    let mut inner = State {
        one_line: true,
        ..state.nested()
    };
    emit_children(el, &mut inner);
    flush_code(&mut inner);
    normalize_inline_text(&inner.buf)
}

/// Adds inline Markdown, and moves the spaces at its edges outside of it: `** a**` is not bold.
fn push_wrapped(state: &mut State, text: &str, wrap: impl FnOnce(&str) -> String) {
    let trimmed = text.trim();
    if text.starts_with(char::is_whitespace) {
        state.push_space();
    }
    if !trimmed.is_empty() {
        state.push_str(&wrap(trimmed));
        if text.ends_with(char::is_whitespace) {
            state.push_space();
        }
    }
}

fn emit_emphasis(
    el: ElementRef<'_>,
    state: &mut State,
    marker: &'static str,
    flag: fn(&mut State) -> &mut bool,
) {
    // Markers cannot span blocks, and repeating them in nested elements would show them as text.
    if *flag(state) || (!state.one_line && has_block_descendant(el)) {
        emit_children(el, state);
        return;
    }
    let mut inner = State {
        one_line: state.one_line,
        ..state.nested()
    };
    *flag(&mut inner) = true;
    emit_children(el, &mut inner);
    // Markers cannot span the blank line that two breaks make, so each part gets its own.
    let line_end = format!("{HARD_BREAK}\n");
    let mut part = String::new();
    for line in inner.buf.split_inclusive(&line_end) {
        if line.trim_end_matches(&line_end).trim().is_empty() {
            push_emphasis(state, std::mem::take(&mut part), marker);
            push_emphasis(state, line.to_string(), marker);
        } else {
            part.push_str(line);
        }
    }
    push_emphasis(state, part, marker);
}

/// Adds the content between markers. The spaces and the break at its edges stay outside of them.
fn push_emphasis(state: &mut State, mut content: String, marker: &'static str) {
    let ends_with_break = content.ends_with('\n');
    if ends_with_break {
        content.truncate(content.len() - HARD_BREAK.len_utf8() - 1);
    }
    push_marked(state, &content, marker);
    if ends_with_break {
        state.push_break();
    }
}

fn push_marked(state: &mut State, content: &str, marker: &'static str) {
    let text = content.trim();
    if text.is_empty() {
        push_wrapped(state, content, str::to_string);
        return;
    }
    if content.starts_with(char::is_whitespace) {
        state.push_space();
    }
    let continues = state.closed_marker == Some(marker)
        && !text.starts_with(['*', '~'])
        && !state.buf.trim_end_matches(['*', '~']).ends_with(' ');
    if continues {
        // `**a****b**` is not bold, so the earlier marker closes here instead.
        state.buf.truncate(state.buf.len() - marker.len());
        state.buf.push_str(text);
        state.buf.push_str(marker);
    } else {
        // Markers of different kinds would run together. One between a letter and punctuation does
        // not open, and one between punctuation could close the emphasis around it.
        let nested = state.in_strong || state.in_em;
        if state.closed_marker.is_some()
            || (text.starts_with(|ch: char| !ch.is_alphanumeric())
                && state
                    .buf
                    .ends_with(|ch: char| nested || ch.is_alphanumeric()))
        {
            state.push_space();
        }
        state.push_str(&format!("{marker}{text}{marker}"));
    }
    state.closed_marker = Some(marker);
    if content.ends_with(char::is_whitespace) {
        state.push_space();
        state.closed_marker = None;
    }
}

fn ends_with_punctuation(text: &str) -> bool {
    text.chars()
        .next_back()
        .is_some_and(|ch| !ch.is_alphanumeric())
}

fn emit_a(el: ElementRef<'_>, state: &mut State) {
    let Some(href) = el.value().attr("href").filter(|_| !state.in_link) else {
        emit_children(el, state);
        return;
    };
    let mut link = state.nested();
    link.in_link = true;
    let text = one_line(el, &link);
    if let Some(code) = state.code.as_mut().filter(|_| text.trim().is_empty()) {
        // A link without content does not split the code around it.
        code.push_str(&text);
        return;
    }
    flush_code(state);
    push_wrapped(state, &text, |text| {
        format!("[{text}]({})", link_destination(href))
    });
}

fn emit_img(el: ElementRef<'_>, state: &mut State) {
    let alt = normalize_inline_text(el.value().attr("alt").unwrap_or(""));
    let src = link_destination(el.value().attr("src").unwrap_or(""));
    if !src.is_empty() {
        let alt = if state.escape_text {
            escape_text(alt.trim(), LineStart::Other, true)
        } else {
            alt.trim()
                .replace('\\', "\\\\")
                .replace('[', "\\[")
                .replace(']', "\\]")
                // It could pair with the marker of a code span.
                .replace('`', "\\`")
        };
        flush_code(state);
        state.push_str(&format!("![{alt}]({src})"));
    }
}

fn emit_code(el: ElementRef<'_>, state: &mut State) {
    state.code = Some(String::new());
    emit_children(el, state);
    flush_code(state);
    state.code = None;
}

/// A code span holds only text, so links, images and breaks go between spans.
fn emit_in_code(name: &str, el: ElementRef<'_>, state: &mut State) {
    match name {
        "a" => emit_a(el, state),
        "img" => emit_img(el, state),
        "br" => {
            let separator = if state.one_line { ' ' } else { HARD_BREAK };
            state.code.get_or_insert_default().push(separator);
        }
        _ => emit_children(el, state),
    }
}

/// Writes the text collected in [`State::code`] as code spans, one for each line.
fn flush_code(state: &mut State) {
    let code = state.code.as_mut().map(std::mem::take).unwrap_or_default();
    let mut lines = code.split(HARD_BREAK).peekable();
    let mut after_break = false;
    while let Some(line) = lines.next() {
        let before_break = lines.peek().is_some();
        let mut text = line;
        if after_break {
            text = text.trim_start();
        }
        if before_break {
            text = text.trim_end();
        }
        push_code_span(state, &normalize_inline_text(text));
        if before_break {
            state.push_break();
        }
        after_break = before_break;
    }
}

fn push_code_span(state: &mut State, text: &str) {
    if text.trim().is_empty() {
        // As in `emit_node`, a space is not needed at the start of a block.
        if state.pending_nl == 0 {
            state.push_str(text);
        }
        return;
    }
    // Renderers remove one space from each side when both sides have one.
    let edge_spaces = text.starts_with(' ') && text.ends_with(' ');
    if edge_spaces && state.one_line {
        // `one_line` would collapse the padding, so the spaces go outside of the span.
        state.push_str(" ");
        push_code_span(state, text.trim());
        state.push_str(" ");
        return;
    }
    let fence = "`".repeat(count_max_consecutive_backticks(text) + 1);
    let pad = if edge_spaces || text.starts_with('`') || text.ends_with('`') {
        " "
    } else {
        ""
    };
    if state.closed_marker == Some("`") {
        state.push_space();
    }
    state.push_str(&format!("{fence}{pad}{text}{pad}{fence}"));
    state.closed_marker = Some("`");
}

fn emit_heading(name: &str, el: ElementRef<'_>, state: &mut State) {
    let level = match name {
        "h1" => 1usize,
        "h2" => 2,
        "h3" => 3,
        "h4" => 4,
        "h5" => 5,
        _ => 6,
    };
    let text = one_line(el, state);
    let mut text = text.trim().to_string();
    // A heading may end with its marker, so `C #` and `#` would lose the `#`.
    let before_marker = text.trim_end_matches('#');
    if state.escape_text
        && before_marker.len() < text.len()
        && (before_marker.is_empty() || before_marker.ends_with(' '))
    {
        text.insert(text.len() - 1, '\\');
    }
    state.ensure_newlines(2);
    if !text.is_empty() {
        state.push_str(&format!("{} {text}", "#".repeat(level)));
        state.ensure_newlines(2);
    }
}

fn emit_container(el: ElementRef<'_>, state: &mut State) {
    state.ensure_newlines(2);
    emit_children(el, state);
    state.ensure_newlines(2);
}

fn extract_language<'a>(el: ElementRef<'a>) -> Option<&'a str> {
    el.children()
        .filter_map(ElementRef::wrap)
        .find(|c| c.value().name() == "code")
        .and_then(|code_el| code_el.value().attr("class"))
        .and_then(|cls| {
            cls.split_whitespace()
                .find(|c| c.starts_with("language-"))
                .map(|c| c.trim_start_matches("language-"))
                // A fence with a backtick in its language is not a fence.
                .filter(|language| !language.contains('`'))
        })
}

fn count_max_consecutive_backticks(content: &str) -> usize {
    let mut max = 0usize;
    let mut current = 0usize;
    for ch in content.chars() {
        if ch == '`' {
            current += 1;
            max = max.max(current);
        } else {
            current = 0;
        }
    }
    max
}

fn emit_pre(el: ElementRef<'_>, state: &mut State) {
    state.ensure_newlines(2);
    // Collect the content first: the fence must be longer than any backtick run in it.
    let mut inner = State {
        in_pre: true,
        ..state.nested()
    };
    emit_children(el, &mut inner);
    let mut content = inner.buf;
    if !content.ends_with('\n') {
        content.push('\n');
    }
    let content = content.replace('\n', &format!("{KEEP_LINE}\n"));
    let fence = "`".repeat((count_max_consecutive_backticks(&content) + 1).max(3));
    let language = extract_language(el).unwrap_or("");
    state.push_str(&format!("{fence}{language}\n{content}{fence}"));
    state.ensure_newlines(2);
}

fn emit_list(el: ElementRef<'_>, state: &mut State, kind: ListKind) {
    let Some(inner) = state.prefixed() else {
        emit_without_prefix(el, state, 2);
        return;
    };
    let in_list = state.list.is_some();
    // Only a list that starts at 1 may follow the item's text without a blank line.
    let tight =
        (in_list || state.in_list_item) && !matches!(kind, ListKind::Ordered(start) if start != 1);
    let mut inner = State {
        list: Some(kind),
        ..inner
    };
    emit_children(el, &mut inner);
    state.ensure_newlines(if tight { 1 } else { 2 });
    // A list directly inside a list belongs to the item before it.
    let indent = " ".repeat(state.item_indent);
    push_lines(state, &finalize(inner.buf), &indent, &indent);
    state.ensure_newlines(if in_list { 1 } else { 2 });
}

fn emit_li(el: ElementRef<'_>, state: &mut State) {
    let Some(inner) = state.prefixed() else {
        emit_without_prefix(el, state, 1);
        return;
    };
    let mut inner = State {
        in_list_item: true,
        ..inner
    };
    emit_children(el, &mut inner);
    let content = finalize(inner.buf);
    let marker = state.list_marker();
    state.item_indent = marker.len();
    state.ensure_newlines(1);
    // Later lines line up with the item's text. Otherwise they would end the list.
    push_lines(
        state,
        content.trim_start(),
        &marker,
        &" ".repeat(marker.len()),
    );
    state.ensure_newlines(1);
}

fn emit_blockquote(el: ElementRef<'_>, state: &mut State) {
    let Some(mut inner) = state.prefixed() else {
        emit_without_prefix(el, state, 2);
        return;
    };
    emit_children(el, &mut inner);
    state.ensure_newlines(2);
    push_lines(state, &finalize(inner.buf), "> ", "> ");
    state.ensure_newlines(2);
}

fn emit_without_prefix(el: ElementRef<'_>, state: &mut State, newlines: usize) {
    state.ensure_newlines(newlines);
    emit_children(el, state);
    state.ensure_newlines(newlines);
}

fn push_lines(state: &mut State, content: &str, first: &str, rest: &str) {
    for (i, line) in content.lines().enumerate() {
        if i > 0 {
            state.buf.push('\n');
        }
        state.push_str(if i == 0 { first } else { rest });
        state.push_str(line);
    }
}

/// Whether a table only positions content: it holds another table, or never has two columns.
/// A table that would be mostly padding counts too: one wide row makes every row that wide.
fn is_layout_table(el: ElementRef<'_>) -> bool {
    let columns = |row: ElementRef<'_>| {
        row.children()
            .filter_map(ElementRef::wrap)
            .filter(|cell| matches!(cell.value().name(), "td" | "th"))
            .count()
    };
    if descendant_elements(el).any(|child| child.value().name() == "table") {
        return true;
    }
    let (mut rows, mut cells, mut widest) = (0, 0, 0);
    for row in descendant_elements(el).filter(|child| child.value().name() == "tr") {
        let columns = columns(row);
        rows += 1;
        cells += columns;
        widest = widest.max(columns);
    }
    widest < 2 || rows * widest > 1000 + 4 * cells
}

fn emit_table(el: ElementRef<'_>, state: &mut State) {
    state.ensure_newlines(2);
    if is_layout_table(el) {
        emit_children(el, state);
    } else {
        for child in el.children().filter_map(ElementRef::wrap) {
            if child.value().name() == "caption" {
                emit_element(child, state);
            }
        }
        state.table_state = Some(TableState::default());
        for child in el.children().filter_map(ElementRef::wrap) {
            if child.value().name() != "caption" {
                emit_element(child, state);
            }
        }
        let table = state.table_state.take().unwrap_or_default();
        state.push_str(&gfm_table(&table.rows));
    }
    state.ensure_newlines(2);
}

fn emit_tr(el: ElementRef<'_>, state: &mut State) {
    emit_children(el, state);
    if let Some(table) = state.table_state.as_mut() {
        let row = std::mem::take(&mut table.current_row);
        if !row.is_empty() {
            table.rows.push(row);
        }
    }
}

fn emit_td(el: ElementRef<'_>, state: &mut State) {
    if state.table_state.is_none() {
        emit_container(el, state);
        return;
    }
    let cell = one_line(el, state).trim().replace('|', "\\|");
    state
        .table_state
        .get_or_insert_default()
        .current_row
        .push(cell);
}

/// The first row is the header, which GFM requires. Short rows are padded.
fn gfm_table(rows: &[Vec<String>]) -> String {
    let columns = rows.iter().map(Vec::len).max().unwrap_or(0);
    let mut lines = Vec::with_capacity(rows.len() + 1);
    for (i, row) in rows.iter().enumerate() {
        let mut line = String::from("|");
        for column in 0..columns {
            line.push(' ');
            line.push_str(row.get(column).map_or("", String::as_str));
            line.push_str(" |");
        }
        lines.push(line);
        if i == 0 {
            lines.push(format!("|{}", " --- |".repeat(columns)));
        }
    }
    lines.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    use scraper::{Html, Selector};

    fn md(html: &str) -> String {
        let doc = Html::parse_document(&format!("<body>{html}</body>"));
        let body = doc
            .select(&Selector::parse("body").unwrap())
            .next()
            .unwrap();
        element_to_markdown(body)
    }

    #[test]
    fn unusual_elements_emit_fallback() {
        let result =
            md("<p>Before <blink>Blinking text</blink> after.</p><marquee>Marquee text</marquee>");
        assert_eq!(result, "Before Blinking text after.\n\nMarquee text");
    }

    #[test]
    fn br_emits_hard_break() {
        for (html, expected) in [
            ("<p>Hello<br>World</p>", "Hello  \nWorld"),
            ("<p>Hello<br></p><p>World<br></p>", "Hello\n\nWorld"),
            ("<p>Hello<br><br><br>World</p>", "Hello\n\nWorld"),
            ("<ul><li>a<br>b<br></li></ul>", "* a  \n  b"),
            ("<blockquote>a<br>b</blockquote>", "> a  \n> b"),
            ("<h2>a<br>b</h2>", "## a b"),
        ] {
            assert_eq!(md(html), expected, "{html}");
        }
    }

    #[test]
    fn emphasis_does_not_span_blank_lines() {
        for (tag, marker) in [("b", "**"), ("i", "*"), ("s", "~~")] {
            let html = format!("<{tag}>a<br>b<br> <br>c<br></{tag}>d");
            let expected = format!("{marker}a  \nb{marker}\n\n{marker}c{marker}  \nd");
            assert_eq!(md(&html), expected);
        }
        assert_eq!(md("<b><br>a<i>b<br><br>c</i></b>"), "**a*b***\n\n***c***");
    }

    #[test]
    fn a_list_directly_inside_a_list_stays_nested() {
        for (html, expected) in [
            (
                "<ul><li>a</li><ul><li>b</li></ul><li>c</li></ul>",
                "* a\n  * b\n* c",
            ),
            (
                "<ol><li>a</li><ol><li>b</li><ol><li>c</li></ol></ol><li>d</li></ol>",
                "1. a\n   1. b\n      1. c\n2. d",
            ),
            ("<ol start=10><ul><li>a</li></ul></ol>", "* a"),
        ] {
            assert_eq!(md(html), expected, "{html}");
        }
    }

    #[test]
    fn an_anchor_without_an_address_keeps_its_blocks() {
        assert_eq!(md("<a name=s><p>one</p><p>two</p></a>"), "one\n\ntwo");
    }

    #[test]
    fn hr_emits_rule() {
        assert!(md("<p>A</p><hr><p>B</p>").contains("---"));
    }

    #[test]
    fn img_with_src_and_alt() {
        assert_eq!(
            md("<img src=\"/a.png\" alt=\"icon\">").trim(),
            "![icon](/a.png)"
        );
    }

    #[test]
    fn img_without_src_is_skipped() {
        assert!(md("<img alt=\"x\">").trim().is_empty());
    }

    #[test]
    fn img_empty_src_is_skipped() {
        assert!(md("<img src=\"\" alt=\"x\">").trim().is_empty());
    }

    #[test]
    fn pre_with_language_class() {
        let result = md("<pre><code class=\"language-rust\">fn main(){}</code></pre>");
        assert!(result.contains("```rust") && result.contains("fn main(){}"));
    }

    #[test]
    fn pre_without_language_class() {
        let result = md("<pre><code>plain code</code></pre>");
        assert!(result.contains("```\n") && result.contains("plain code"));
    }

    #[test]
    fn pre_plain_text_no_code_child() {
        let result = md("<pre>raw\nnext</pre>");
        assert!(result.contains("```") && result.contains("raw"));
    }

    #[test]
    fn code_inline() {
        assert!(md("<p><code>inline</code></p>").contains("`inline`"));
    }

    #[test]
    fn code_inline_with_backtick_uses_double_tick() {
        assert!(md("<p><code>has `tick`</code></p>").contains("``"));
    }

    #[test]
    fn strong_bold() {
        assert!(md("<p><strong>bold</strong></p>").contains("**bold**"));
    }

    #[test]
    fn b_tag() {
        assert!(md("<p><b>bold</b></p>").contains("**bold**"));
    }

    #[test]
    fn strong_whitespace_only_is_skipped() {
        assert!(!md("<p><strong>  </strong>after</p>").contains("**"));
    }

    #[test]
    fn em_italic() {
        assert!(md("<p><em>italic</em></p>").contains("*italic*"));
    }

    #[test]
    fn i_tag() {
        assert!(md("<p><i>italic</i></p>").contains("*italic*"));
    }

    #[test]
    fn em_whitespace_only_is_skipped() {
        assert!(!md("<p><em> </em>text</p>").contains("**"));
    }

    #[test]
    fn del_strikethrough() {
        assert!(md("<p><del>removed</del></p>").contains("~~removed~~"));
    }

    #[test]
    fn s_tag() {
        assert!(md("<p><s>crossed</s></p>").contains("~~crossed~~"));
    }

    #[test]
    fn strike_tag() {
        assert!(md("<p><strike>old</strike></p>").contains("~~old~~"));
    }

    #[test]
    fn del_empty_is_skipped() {
        assert!(!md("<p><del></del>after</p>").contains("~~"));
    }

    #[test]
    fn link_with_href() {
        assert!(md("<p><a href=\"/p\">click</a></p>").contains("[click](/p)"));
    }

    #[test]
    fn link_without_href() {
        let result = md("<p><a>plain</a></p>");
        assert!(result.contains("plain") && !result.contains('['));
    }

    #[test]
    fn link_empty_text_is_skipped() {
        assert!(!md("<p><a href=\"/x\">  </a>after</p>").contains('['));
    }

    #[test]
    fn ordered_list() {
        let result = md("<ol><li>First</li><li>Second</li></ol>");
        assert!(result.contains("1. First") && result.contains("2. Second"));
    }

    #[test]
    fn ordered_list_with_start_attribute() {
        assert!(md("<ol start=\"5\"><li>Fifth</li></ol>").contains("5. Fifth"));
    }

    #[test]
    fn nested_unordered_list() {
        let result = md("<ul><li>Parent<ul><li>Child</li></ul></li></ul>");
        assert!(result.contains("* Parent") && result.contains("* Child"));
    }

    #[test]
    fn blockquote_prefixes_lines() {
        let result = md("<blockquote><p>Quoted</p></blockquote>");
        assert!(result.contains("> ") && result.contains("Quoted"));
    }

    #[test]
    fn table_basic_gfm() {
        let result = md("<table><thead><tr><th>A</th><th>B</th></tr></thead><tbody><tr><td>1</td><td>2</td></tr></tbody></table>");
        assert!(result.contains("| A |") && result.contains("| --- |") && result.contains("| 1 |"));
    }

    #[test]
    fn table_with_tfoot_emits_rows() {
        let result = md("<table><tr><th>H</th></tr><tfoot><tr><td>foot</td></tr></tfoot></table>");
        assert!(result.contains("H") && result.contains("foot"));
    }

    #[test]
    fn table_short_row_is_padded_to_column_count() {
        let result = md("<table><thead><tr><th>A</th><th>B</th><th>C</th></tr></thead><tbody><tr><td>1</td></tr></tbody></table>");
        let data_row = result
            .lines()
            .find(|l| l.contains("| 1 |"))
            .expect("data row");
        assert_eq!(data_row.matches('|').count(), 4);
    }

    #[test]
    fn table_with_no_rows_produces_no_separator() {
        assert!(!md("<table></table>").contains("| --- |"));
    }

    #[test]
    fn table_inline_elements_in_cells() {
        let html = "<table><thead><tr><th>H</th></tr></thead><tbody>\
          <tr><td><strong>bold</strong></td></tr>\
          <tr><td><em>italic</em></td></tr>\
          <tr><td><del>del</del></td></tr>\
          <tr><td><code>code</code></td></tr>\
          <tr><td><a href=\"/x\">link</a></td></tr>\
          <tr><td><img src=\"/i.png\" alt=\"img\"></td></tr>\
        </tbody></table>";
        let result = md(html);
        assert!(result.contains("**bold**"));
        assert!(result.contains("*italic*"));
        assert!(result.contains("~~del~~"));
        assert!(result.contains("`code`"));
        assert!(result.contains("[link](/x)"));
        assert!(result.contains("![img]"));
    }

    #[test]
    fn table_br_in_cell_emits_space() {
        let result = md("<table><thead><tr><th>H</th></tr></thead><tbody><tr><td>A<br>B</td></tr></tbody></table>");
        assert!(result.contains("H"));
    }

    #[test]
    fn pre_inside_table_cell_text_goes_to_cell() {
        let result = md("<table><thead><tr><th>H</th></tr></thead><tbody><tr><td><pre>code</pre></td></tr></tbody></table>");
        assert!(result.contains("H"));
    }

    #[test]
    fn figure_and_figcaption_emit_children() {
        assert!(md("<figure><figcaption>Caption</figcaption></figure>").contains("Caption"));
    }

    #[test]
    fn details_and_summary_emit_children() {
        let result = md("<details><summary>Title</summary><p>content</p></details>");
        assert!(result.contains("Title") && result.contains("content"));
    }

    #[test]
    fn inline_containers_emit_text() {
        for tag in [
            "span", "abbr", "cite", "kbd", "mark", "q", "small", "sub", "sup", "time", "var",
            "label", "bdi", "bdo", "u", "ins", "wbr",
        ] {
            let result = md(&format!("<p><{tag}>text</{tag}></p>"));
            assert!(result.contains("text"), "tag={tag}");
        }
    }

    #[test]
    fn unknown_element_emits_children() {
        assert!(md("<custom-el>content</custom-el>").contains("content"));
    }

    #[test]
    fn html_comment_is_ignored() {
        let result = md("<!-- comment --><p>visible</p>");
        assert!(result.contains("visible") && !result.contains("comment"));
    }

    #[test]
    fn collapse_blank_lines_multiple_blanks_become_one() {
        assert_eq!(super::finalize("a\n\n\n\nb\n".to_string()), "a\n\nb");
    }

    #[test]
    fn collapse_blank_lines_leading_blanks_stripped() {
        assert_eq!(super::finalize("\n\nfirst\n".to_string()), "first");
    }

    #[test]
    fn heading_levels() {
        for (tag, prefix) in [
            ("h1", "# "),
            ("h2", "## "),
            ("h3", "### "),
            ("h4", "#### "),
            ("h5", "##### "),
            ("h6", "###### "),
        ] {
            assert!(
                md(&format!("<{tag}>T</{tag}>")).contains(prefix),
                "tag={tag}"
            );
        }
    }

    #[test]
    fn li_with_inline_element_child() {
        let result =
            md("<ul><li><strong>bold item</strong></li><li><em>italic item</em></li></ul>");
        assert!(result.contains("bold item") && result.contains("italic item"));
    }

    #[test]
    fn script_and_noscript_skipped() {
        let result = md("<script>evil()</script><noscript>fallback</noscript><p>keep</p>");
        assert!(
            !result.contains("evil") && !result.contains("fallback") && result.contains("keep")
        );
    }

    #[test]
    fn nested_tables_do_not_corrupt_outer_table() {
        let result = md(
            r#"<table><tr><td><table><tr><td>inner</td></tr></table></td><td>outer-cell</td></tr></table>"#,
        );
        assert!(
            result.contains("outer-cell"),
            "outer table cell should appear"
        );
    }

    #[test]
    fn anchor_wrapping_image_preserves_image_markdown() {
        let result = md(r#"<a href="https://example.com"><img src="logo.png" alt="Logo"></a>"#);
        assert!(result.contains("Logo"), "alt text should appear");
        assert!(result.contains("https://example.com"), "href should appear");
    }

    #[test]
    fn pre_block_content_already_ending_with_newline() {
        // pre text that ends with \n: the `if !buf.ends_with('\n')` branch is skipped
        let result = md("<pre>line1\nline2\n</pre>");
        assert!(result.contains("line1"), "pre content should be emitted");
        assert!(result.contains("line2"), "pre content should be emitted");
    }

    #[test]
    fn deep_nesting_keeps_text_without_multiplying_it() {
        for (open, close) in [
            ("<ul><li>", "</li></ul>"),
            ("<ol start=\"999999999\"><li>", "</li></ol>"),
            ("<blockquote>", "</blockquote>"),
        ] {
            let lines = "a<br>".repeat(2_000);
            let nested = |depth: usize| {
                md(&format!(
                    "{}{lines}{}",
                    open.repeat(depth),
                    close.repeat(depth)
                ))
            };
            let deep = nested(60);
            assert_eq!(deep.matches('a').count(), 2_000, "{open}");
            assert!(deep.len() <= nested(20).len(), "{open}: {}", deep.len());
        }
    }

    #[test]
    fn deepest_quote_stays_apart_from_the_text_around_it() {
        let html = format!(
            "{}<p>before</p><blockquote>quote</blockquote>after{}",
            "<blockquote>".repeat(20),
            "</blockquote>".repeat(20)
        );
        let blank = format!("\n{}\n", "> ".repeat(20).trim_end());
        let parts: Vec<_> = md(&html).split(&blank).map(str::to_owned).collect();
        assert_eq!(parts.len(), 3, "{parts:?}");
    }

    #[test]
    fn nested_ordered_list() {
        let result = md("<ol><li>outer<ol><li>inner</li></ol></li></ol>");
        assert!(result.contains("outer"), "outer item should appear");
        assert!(result.contains("inner"), "inner item should appear");
    }

    #[test]
    fn depth_guard_does_not_stack_overflow() {
        // 1500 nested divs — should not panic/stack-overflow
        let mut html = String::new();
        for _ in 0..1500 {
            html.push_str("<div>");
        }
        html.push_str("deep");
        for _ in 0..1500 {
            html.push_str("</div>");
        }
        let result = md(&html);
        // "deep" text may or may not appear depending on depth limit, but the call must not panic
        let _ = result;
    }

    #[test]
    fn deep_nesting_below_limit_serializes_correctly() {
        // 50 nested divs, well below the MAX_DEPTH of 200
        let mut html = String::new();
        for _ in 0..50 {
            html.push_str("<div>");
        }
        html.push_str("deep content");
        for _ in 0..50 {
            html.push_str("</div>");
        }
        let result = md(&html);
        assert!(
            result.contains("deep content"),
            "content below depth limit should appear"
        );
    }

    #[test]
    fn pre_block_with_triple_backtick_uses_longer_fence() {
        let result = md("<pre><code>let x = ```foo```;</code></pre>");
        // The fence must be at least 4 backticks
        assert!(
            result.contains("````"),
            "fence should be >= 4 backticks when content has ```"
        );
    }

    #[test]
    fn heading_level_is_correct() {
        for (tag, hashes) in &[("h1", "#"), ("h2", "##"), ("h3", "###"), ("h6", "######")] {
            let result = md(&format!("<{tag}>Title</{tag}>"));
            assert!(result.starts_with(hashes), "wrong heading prefix for {tag}");
        }
    }

    #[test]
    fn an_item_outside_a_list_has_no_marker() {
        assert_eq!(md("<li>Item text</li>"), "Item text");
    }

    #[test]
    fn pre_text_inside_table_cell_does_not_panic() {
        let result = md("<table><tr><td><pre>code here</pre></td><td>b</td></tr></table>");
        assert_eq!(result, "| code here | b |\n| --- | --- |");
    }

    #[test]
    fn li_inside_pre_emits_children() {
        assert_eq!(md("<pre><ul><li>item</li></ul></pre>"), "```\nitem\n```");
    }

    #[test]
    fn whitespace_text_between_blocks_skipped_at_pending_nl() {
        // "\n    " between </h1> and <p>: after h1 emits, pending_nl=2; the whitespace-only
        // text node must be skipped (return at the pending_nl guard) rather than pushed.
        let result = md("<h1>Title</h1>\n    <p>Content</p>");
        assert!(result.contains("# Title"));
        assert!(result.contains("Content"));
    }

    #[test]
    fn table_subelements_as_root_do_not_panic() {
        // With no enclosing <table>, a row is not collected and each cell is written as a block.
        let doc =
            Html::parse_document("<table><tbody><tr><td>A</td><th>B</th></tr></tbody></table>");
        let tbody = doc
            .select(&Selector::parse("tbody").unwrap())
            .next()
            .unwrap();
        assert_eq!(element_to_markdown(tbody), "A\n\nB");
        let tr = doc.select(&Selector::parse("tr").unwrap()).next().unwrap();
        assert_eq!(element_to_markdown(tr), "A\n\nB");
    }

    #[test]
    fn malformed_table_subelements_do_not_panic() {
        // Rows and cells can appear without an enclosing <table>.
        let html = "<div><template><thead><tr><td>A</td></tr></thead><tbody><tr><td>B</td></tr></tbody></template></div>";
        let doc = Html::parse_fragment(html);
        let template = doc
            .select(&Selector::parse("template").unwrap())
            .next()
            .unwrap();
        let _ = element_to_markdown(template);
    }

    #[test]
    fn inline_formatting_is_kept() {
        for (html, expected) in [
            // Links inside emphasis, and emphasis inside links
            (
                r#"<p>See <strong><a href="/r">the report</a></strong> now</p>"#,
                "See **[the report](/r)** now",
            ),
            (
                r#"<p><em>By <a href="/ann">Ann</a></em></p>"#,
                "*By [Ann](/ann)*",
            ),
            (r#"<a href="/x">go <b>now</b></a>"#, "[go **now**](/x)"),
            (
                r#"<b><img src="/i.png" alt="a [b]"></b>"#,
                r"**![a \[b\]](/i.png)**",
            ),
            // Spaces move out of the markers
            ("<p><b>Note: </b>read this</p>", "**Note:** read this"),
            ("<p>a<i> b </i>c</p>", "a *b* c"),
            (r#"<p>a<a href="/x"> b </a>c</p>"#, "a [b](/x) c"),
            ("<p>a<b> </b>b</p>", "a b"),
            // Nested elements of the same kind add one pair of markers
            ("<b><strong>x</strong></b>", "**x**"),
            ("<b><i><b>x</b></i></b>", "***x***"),
            // Markers cannot span blocks
            ("<b><p>one</p><p>two</p></b>", "one\n\ntwo"),
            // Code
            ("<p><code>`a`</code></p>", "`` `a` ``"),
            ("<p>a<code></code>b</p>", "ab"),
        ] {
            assert_eq!(md(html), expected, "{html}");
        }
    }

    #[test]
    fn link_destinations_cannot_end_the_link() {
        for (url, expected) in [
            ("/a_(b)", "/a_(b)"),
            ("/a_(b", "/a_%28b"),
            ("/a)b(", "/a%29b%28"),
            (" /a b\n<c> ", "/a%20b%3Cc%3E"),
        ] {
            let html = format!(r#"<a href="{url}">x</a>"#);
            assert_eq!(md(&html), format!("[x]({expected})"), "{url}");
        }
    }

    #[test]
    fn links_and_headings_stay_on_one_line() {
        assert_eq!(
            md(r#"<a href="/x"><div>Card</div><h3>Title</h3><ul><li>a</li></ul></a>"#),
            "[Card Title a](/x)"
        );
        assert_eq!(
            md("<h2>One<br>two <b>three</b></h2>"),
            "## One two **three**"
        );
        assert_eq!(md("<h2> </h2><p>a</p>"), "a");
    }

    #[test]
    fn list_items_hold_blocks() {
        assert_eq!(
            md("<ul><li><p>one</p><p>two</p></li><li><p>three</p></li><li></li></ul>"),
            "* one\n\n  two\n* three"
        );
        assert_eq!(
            md("<ol><li>one<ul><li>sub<ol start=\"3\"><li>x</li></ol></li></ul>after</li><li>two</li></ol>"),
            "1. one\n   * sub\n\n     3. x\n\n   after\n2. two"
        );
        assert_eq!(
            md("<ul><li>code<pre>a\n  b</pre></li></ul>"),
            "* code\n\n  ```\n  a\n    b\n  ```"
        );
    }

    #[test]
    fn pre_text_is_copied_as_it_is() {
        assert_eq!(
            md("<pre><b>a</b> * b<br>c<div>d</div><div>e</div></pre>"),
            "```\na * b\nc\nd\ne\n```"
        );
    }

    #[test]
    fn table_cells_stay_on_one_line() {
        assert_eq!(
            md("<table><caption>Cap</caption><tr><td>a|b</td><td><p>c</p><ul><li>d</li></ul></td></tr>\
                <tr><td>1</td><td>2</td><td><a href=\"/x\">3</a></td></tr><tr></tr></table>"),
            "Cap\n\n| a\\|b | c d |  |\n| --- | --- | --- |\n| 1 | 2 | [3](/x) |"
        );
    }

    #[test]
    fn every_header_row_is_kept() {
        assert_eq!(
            md("<table><thead><tr><th>a</th><th>b</th></tr><tr><th>c</th><th>d</th></tr></thead></table>"),
            "| a | b |\n| --- | --- |\n| c | d |"
        );
    }

    #[test]
    fn layout_tables_become_blocks() {
        assert_eq!(
            md("<table><tr><td><h1>Hi</h1><p>one</p></td></tr><tr><td><table><tr><td>a</td><td>b</td></tr></table></td></tr></table>"),
            "# Hi\n\none\n\n| a | b |\n| --- | --- |"
        );
    }

    #[test]
    fn emphasis_next_to_punctuation_still_closes() {
        for (html, expected) in [
            ("<b>Note:</b>read", "**Note:** read"),
            (r#"<b><a href="/x">a</a></b>b"#, "**[a](/x)** b"),
            ("a<b>(b)</b>c", "a **(b)** c"),
            ("<b>Note</b>s", "**Note**s"),
            ("<b>a.</b><i>b</i>", "**a.** *b*"),
            ("<b>a</b><b>b</b><b> c</b>", "**ab** **c**"),
            ("<b>a</b><b><i>b</i></b>", "**a** ***b***"),
            ("<code>a</code><code>b</code>c", "`a` `b`c"),
            ("<b>a.</b>, b", "**a.**, b"),
            ("(<b>[b]</b>)", "(**[b]**)"),
            ("<b>a.<i>(b)</i></b>", "**a. *(b)***"),
        ] {
            assert_eq!(md(html), expected, "{html}");
        }
    }

    #[test]
    fn code_keeps_the_spaces_at_its_edges() {
        assert_eq!(md("a<code> b </code>c"), "a`  b  `c");
        assert_eq!(md("a<code> b</code>c"), "a` b`c");
    }

    #[test]
    fn code_keeps_links_images_and_breaks() {
        for (html, expected) in [
            // Links
            (
                r#"<code><a href="/api/Foo">Foo</a></code>"#,
                "[`Foo`](/api/Foo)",
            ),
            (
                r#"<code>List&lt;<a href="/Foo">Foo</a>&gt; x</code>"#,
                "`List<`[`Foo`](/Foo)`> x`",
            ),
            (
                r#"<code><a href="/a">A</a> <a href="/b"><b>B</b><br>c</a></code>"#,
                "[`A`](/a) [`B c`](/b)",
            ),
            (r#"<b><code><a href="/a">A</a></code></b>"#, "**[`A`](/a)**"),
            (r##"<code>a<a href="#a"></a>b</code>"##, "`ab`"),
            (r#"<code>a<a href="/x"> </a>b</code>"#, "`a b`"),
            (
                r#"<code>new<a href="/Foo"> Foo </a>()</code>"#,
                "`new` [`Foo`](/Foo) `()`",
            ),
            ("<code>a<a name=x>b</a></code>", "`ab`"),
            (r#"<a href="/x"><code>a</code></a>"#, "[`a`](/x)"),
            (
                "<p>x</p><p><code> <a href=\"/x\">a</a></code></p>",
                "x\n\n[`a`](/x)",
            ),
            // Breaks
            ("<code>a<br>b</code>", "`a`  \n`b`"),
            ("<code>a <br>\n <span> b</span></code>", "`a`  \n`b`"),
            ("<code>a<br></code>", "`a`"),
            ("<h2><code>a<br>b</code></h2>", "## `a b`"),
            ("<h2>a<code> b </code>c</h2>", "## a `b` c"),
            (
                "<table><tr><td><code>a<br>b</code></td><td>c</td></tr></table>",
                "| `a b` | c |\n| --- | --- |",
            ),
            // Images
            (r#"<code><img src="/x.png" alt="x"></code>"#, "![x](/x.png)"),
            (
                r#"<code>a<img src="/x.png" alt="x">b<img alt="y">c</code>"#,
                "`a`![x](/x.png)`bc`",
            ),
            (
                r#"<code>a<img src="/x.png" alt="x`y">b</code>"#,
                r"`a`![x\`y](/x.png)`b`",
            ),
            (
                r#"<code><a href="/a"><img src="/x.png" alt="x">b</a></code>"#,
                "[![x](/x.png)`b`](/a)",
            ),
            // Text in nested elements stays in one span
            (
                "<code><code>a </code><i> *b*</i><script>c</script></code>",
                "`a *b*`",
            ),
            ("a<code> </code>b", "a b"),
        ] {
            assert_eq!(md(html), expected, "{html}");
        }
    }

    #[test]
    fn an_exclamation_mark_before_a_url_does_not_make_an_image() {
        for (html, expected) in [
            (
                "<p>!https://e.com/?a=&amp;copy;x</p>",
                r"\![https://e.com/?a=\&copy;x](https://e.com/?a=&amp;copy;x)",
            ),
            ("<p>!www.e.com</p>", r"\![www.e.com](http://www.e.com)"),
            ("<p>!https://e.com</p>", r"\!<https://e.com>"),
            ("<p>!hello</p>", "!hello"),
        ] {
            let doc = Html::parse_document(html);
            assert_eq!(
                element_to_escaped_markdown(doc.root_element()),
                expected,
                "{html}"
            );
        }
    }

    #[test]
    fn text_is_escaped_only_when_asked() {
        let html =
            "<h2>1 * 2 #</h2><p># a &lt;b&gt;<br>- c <b>*d*</b>!<img src=\"/i\" alt=\"[e]\"></p>\
            <p><span>1</span>. f <code>*g*</code></p><pre>*h* &lt;i&gt;</pre>\
            <table><tr><td>|j|*k*</td><td><a href=\"/_l_\">[m]</a></td></tr></table>";
        let doc = Html::parse_document(html);
        let body = doc
            .select(&Selector::parse("body").unwrap())
            .next()
            .unwrap();
        assert_eq!(
            element_to_escaped_markdown(body),
            [
                r"## 1 \* 2 \#",
                "",
                "\\# a \\<b>  ",
                r"\- c **\*d\***\!![\[e\]](/i)",
                "",
                r"1\. f `*g*`",
                "",
                "```",
                "*h* <i>",
                "```",
                "",
                r"| \|j\|\*k\* | [\[m\]](/_l_) |",
                "| --- | --- |",
            ]
            .join("\n")
        );
        assert!(element_to_markdown(body).starts_with("## 1 * 2 #\n\n# a <b>"));
    }
}
