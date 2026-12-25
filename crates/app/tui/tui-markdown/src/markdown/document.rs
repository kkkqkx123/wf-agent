//! Backend-neutral document model for markdown content.
//!
//! The parser produces a [`Document`] carrying semantic roles only, with no
//! terminal types. Terminal output is derived afterwards through an adapter,
//! so a second frontend can reuse the same parse and wrap logic with its own
//! font metrics. Math spans keep the raw expression beside the readable
//! fallback text.

use pulldown_cmark::{Event, Parser, Tag, TagEnd};

use super::dialect::parser_options;
use super::math::{latex_to_unicode, normalize_math_source, render_display_math};
use super::render_options::RenderOptions;

/// Semantic style role for a span, independent of any backend palette.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum StyleRole {
    #[default]
    Text,
    Dim,
    Strong,
    Code,
    Link,
    Html,
    Reasoning,
    Math,
}

/// Background fill role for a span.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum FillRole {
    #[default]
    None,
    Code,
}

/// Inline text attributes carried beside the semantic role.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct TextAttrs {
    pub bold: bool,
    pub italic: bool,
    pub strikethrough: bool,
    pub underline: bool,
}

/// Smallest renderable unit: readable text plus an optional raw expression.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StyledSpan {
    pub text: String,
    pub latex: Option<String>,
    pub role: StyleRole,
    pub fill: FillRole,
    pub attrs: TextAttrs,
    /// Link or image destination when this span belongs to a link,
    /// recorded so plain-text projections can retain the target.
    pub link: Option<String>,
}

impl StyledSpan {
    pub fn text(text: impl Into<String>, role: StyleRole) -> Self {
        Self {
            text: text.into(),
            latex: None,
            role,
            fill: FillRole::None,
            attrs: TextAttrs::default(),
            link: None,
        }
    }

    pub fn math(display: impl Into<String>, latex: impl Into<String>) -> Self {
        Self {
            text: display.into(),
            latex: Some(latex.into()),
            role: StyleRole::Math,
            fill: FillRole::None,
            attrs: TextAttrs::default(),
            link: None,
        }
    }
}

/// One unwrapped logical line composed of semantic spans.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct StyledLine {
    pub spans: Vec<StyledSpan>,
}

impl StyledLine {
    pub fn plain_text(&self) -> String {
        let mut out = String::new();
        for span in &self.spans {
            out.push_str(&span.text);
        }
        out
    }

    /// Width in cells measured over grapheme clusters so ZWJ sequences and
    /// flags count once.
    pub fn width(&self, cell_width: fn(char) -> usize) -> usize {
        use unicode_segmentation::UnicodeSegmentation;
        self.spans
            .iter()
            .flat_map(|span| span.text.graphemes(true))
            .map(|g| g.chars().map(cell_width).max().unwrap_or(0))
            .sum()
    }
}

/// Block-level content of a document.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DocBlock {
    Paragraph(Vec<StyledLine>),
    Heading {
        level: u8,
        lines: Vec<StyledLine>,
    },
    Code {
        language: Option<String>,
        lines: Vec<String>,
        /// Source line of the opening fence (or first indented-code line).
        start_line: usize,
        /// Source line of the closing fence (or last indented-code line).
        end_line: usize,
    },
    /// A block quote wrapping the blocks it contains, so quoted headings,
    /// code, lists and nested quotes keep their own block kind.
    Quote(Vec<DocBlock>),
    Rule,
    /// A standalone display-math block rendered as a framed expression.
    Math(Vec<StyledLine>),
    List(Vec<ListItem>),
    Table {
        headers: Vec<String>,
        rows: Vec<Vec<String>>,
    },
}

/// One list item: its lines plus the marker the item carries in plain
/// projections (bullet, ordinal, or task-adjacent prefix including
/// nesting indentation). Styled rendering emits the marker before the
/// first line and aligns continuation lines under it, mirroring the
/// projection; the wrapped plain view keeps its marker-free layout.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ListItem {
    pub marker: Option<String>,
    pub lines: Vec<StyledLine>,
}

/// Backend-neutral parsed document.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Document {
    pub blocks: Vec<DocBlock>,
}

impl Document {
    pub fn is_empty(&self) -> bool {
        self.blocks.is_empty()
    }

    pub fn plain_text(&self) -> String {
        document_plain_text(self)
    }
}

/// Terminal column width for one character.
pub fn terminal_cell_width(ch: char) -> usize {
    unicode_width::UnicodeWidthChar::width(ch).unwrap_or(0)
}

/// Display width of a string in terminal columns: per grapheme cluster the
/// widest constituent character (ZWJ emoji families and flags count once,
/// combining marks add nothing), summed over clusters. This is the single
/// measurement used by wrapping, padding and table layout.
pub fn display_width(text: &str) -> usize {
    use unicode_segmentation::UnicodeSegmentation;
    text.graphemes(true)
        .map(|grapheme| grapheme.chars().map(terminal_cell_width).max().unwrap_or(0))
        .sum()
}

/// Wrap one logical line into display rows measured by `cell_width`.
/// Iterates grapheme clusters so ZWJ sequences and flags never split.
pub fn wrap_line(
    line: &StyledLine,
    width: usize,
    cell_width: fn(char) -> usize,
) -> Vec<StyledLine> {
    use unicode_segmentation::UnicodeSegmentation;
    let width = width.max(1);
    let mut rows: Vec<StyledLine> = Vec::new();
    let mut current = StyledLine::default();
    let mut current_width = 0usize;
    for span in &line.spans {
        let mut text = String::new();
        let mut text_width = 0usize;
        for grapheme in span.text.graphemes(true) {
            let cw = grapheme.chars().map(cell_width).max().unwrap_or(0);
            if current_width + text_width + cw > width {
                if !text.is_empty() {
                    current.spans.push(StyledSpan {
                        text: std::mem::take(&mut text),
                        latex: span.latex.clone(),
                        role: span.role,
                        fill: span.fill,
                        attrs: span.attrs,
                        link: span.link.clone(),
                    });
                    text_width = 0;
                }
                rows.push(std::mem::take(&mut current));
                current_width = 0;
                if cw > width {
                    current.spans.push(StyledSpan {
                        text: grapheme.to_string(),
                        latex: None,
                        role: span.role,
                        fill: span.fill,
                        attrs: span.attrs,
                        link: span.link.clone(),
                    });
                    rows.push(std::mem::take(&mut current));
                    continue;
                }
            }
            text.push_str(grapheme);
            text_width += cw;
        }
        if !text.is_empty() {
            current_width += text_width;
            current.spans.push(StyledSpan {
                text,
                latex: span.latex.clone(),
                role: span.role,
                fill: span.fill,
                attrs: span.attrs,
                link: span.link.clone(),
            });
        }
    }
    if !current.spans.is_empty() {
        rows.push(current);
    }
    if rows.is_empty() {
        rows.push(StyledLine::default());
    }
    rows
}

/// Wrap a whole document into display rows.
pub fn wrap_document(
    doc: &Document,
    width: usize,
    cell_width: fn(char) -> usize,
) -> Vec<StyledLine> {
    let mut rows = wrap_blocks(&doc.blocks, width, cell_width);
    if rows.is_empty() {
        rows.push(StyledLine::default());
    }
    rows
}

/// Wrap a block sequence into display rows; block quotes recurse into their
/// wrapped content so a quoted block keeps its inner wrapping.
fn wrap_blocks(
    blocks: &[DocBlock],
    width: usize,
    cell_width: fn(char) -> usize,
) -> Vec<StyledLine> {
    let mut rows = Vec::new();
    for block in blocks {
        match block {
            DocBlock::Paragraph(lines) | DocBlock::Heading { lines, .. } => {
                for line in lines {
                    rows.extend(wrap_line(line, width, cell_width));
                }
            }
            DocBlock::Quote(inner) => {
                rows.extend(wrap_blocks(inner, width, cell_width));
            }
            DocBlock::Math(lines) => {
                for line in lines {
                    rows.extend(wrap_line(line, width, cell_width));
                }
            }
            DocBlock::Code { lines, .. } => {
                for raw in lines {
                    let line = StyledLine {
                        spans: vec![StyledSpan {
                            text: raw.clone(),
                            latex: None,
                            role: StyleRole::Code,
                            fill: FillRole::Code,
                            attrs: TextAttrs::default(),
                            link: None,
                        }],
                    };
                    rows.extend(wrap_line(&line, width, cell_width));
                }
            }
            DocBlock::Rule => rows.push(StyledLine::default()),
            DocBlock::List(items) => {
                for item in items {
                    for line in &item.lines {
                        rows.extend(wrap_line(line, width, cell_width));
                    }
                }
            }
            DocBlock::Table {
                headers,
                rows: body,
            } => {
                rows.extend(wrap_table(headers, body, width, cell_width));
            }
        }
    }
    rows
}

/// Wrap a table block. Headed tables always use the record layout
/// (`Header: cell` lines wrapped at the full width): aligned columns
/// were unreachable because the shared-width arithmetic always exceeds
/// the frame, and one width-independent form keeps wide and narrow
/// screens in agreement. Headerless tables have no column names to
/// label records with, so they keep aligned rows: columns share the
/// width evenly, narrative cells wrap while token-heavy cells
/// (code-like, no spaces) truncate with an ellipsis.
pub fn wrap_table(
    headers: &[String],
    rows: &[Vec<String>],
    width: usize,
    cell_width: fn(char) -> usize,
) -> Vec<StyledLine> {
    use unicode_segmentation::UnicodeSegmentation;
    if headers.is_empty() && rows.is_empty() {
        return vec![StyledLine::default()];
    }
    let cols = headers
        .len()
        .max(rows.iter().map(|r| r.len()).max().unwrap_or(0))
        .max(1);
    if !headers.is_empty() {
        let mut out = Vec::new();
        for (index, row) in rows.iter().enumerate() {
            if index > 0 {
                out.push(StyledLine::default());
            }
            for column in 0..cols {
                let label = headers.get(column).map(String::as_str).unwrap_or("");
                let cell = row.get(column).map(String::as_str).unwrap_or("");
                let line = StyledLine {
                    spans: vec![StyledSpan::text(
                        format!("{label}: {cell}"),
                        StyleRole::Text,
                    )],
                };
                out.extend(wrap_line(&line, width.max(1), cell_width));
            }
        }
        if out.is_empty() {
            out.push(StyledLine::default());
        }
        return out;
    }
    let sep_width = cols.saturating_add(1);
    let col_width = (width.saturating_sub(sep_width) / cols.max(1)).max(4);
    let mut out = Vec::new();
    let wrap_cell = |text: &str| -> Vec<String> {
        if display_width(text) <= col_width {
            return vec![text.to_string()];
        }
        if !text.contains(' ') && !text.contains('\t') {
            let clipped: String = text
                .graphemes(true)
                .take(col_width.saturating_sub(1))
                .collect();
            return vec![format!("{clipped}…")];
        }
        let line = StyledLine {
            spans: vec![StyledSpan::text(text.to_string(), StyleRole::Text)],
        };
        wrap_line(&line, col_width, cell_width)
            .iter()
            .map(|row| row.plain_text())
            .collect()
    };
    let format_row = |cells: &[String]| -> Vec<StyledLine> {
        let wrapped: Vec<Vec<String>> = (0..cols)
            .map(|c| wrap_cell(cells.get(c).map(String::as_str).unwrap_or("")))
            .collect();
        let height = wrapped.iter().map(|c| c.len()).max().unwrap_or(1);
        (0..height)
            .map(|r| {
                let text = (0..cols)
                    .map(|c| {
                        let cell = wrapped[c].get(r).map(String::as_str).unwrap_or("");
                        format!("│ {} ", pad_to(cell, col_width))
                    })
                    .collect::<String>()
                    + "│";
                StyledLine {
                    spans: vec![StyledSpan::text(text, StyleRole::Text)],
                }
            })
            .collect()
    };
    for row in rows {
        out.extend(format_row(row));
    }
    out
}

fn pad_to(text: &str, width: usize) -> String {
    let w = display_width(text);
    if w >= width {
        return text.to_string();
    }
    format!("{text}{}", " ".repeat(width - w))
}

/// Parse markdown source into a backend-neutral document.
pub fn parse_document(src: &str) -> Document {
    parse_document_with_options(src, &RenderOptions::default())
}

/// Whether a fenced code block holds a diagram source. Diagram fences keep
/// their source lines verbatim as a text fallback, so the原文 is never
/// dropped even when no raster backend is available.
pub fn is_mermaid_block(language: Option<&str>) -> bool {
    language.is_some_and(|lang| lang.trim().eq_ignore_ascii_case("mermaid"))
}

/// Parse markdown source under explicit render options. Math delimiters,
/// fences and environments normalize first so streaming and whole-source
/// renders agree; inline math always renders Unicode while display math
/// follows the latex mode (image requests keep Unicode plus a reason since
/// no backend is bundled). Spacing and chart modes do not change the parsed
/// blocks; they ride along to layout through the preparation keys.
pub fn parse_document_with_options(src: &str, options: &RenderOptions) -> Document {
    let mut blocks: Vec<DocBlock> = Vec::new();
    let mut current: Vec<StyledSpan> = Vec::new();
    let mut lines: Vec<StyledLine> = Vec::new();
    let mut code_lines: Vec<String> = Vec::new();
    let mut code_language: Option<String> = None;
    let mut in_code = false;
    let mut list_items: Vec<ListItem> = Vec::new();
    let mut in_item = false;
    let mut item_lines: Vec<StyledLine> = Vec::new();
    // Open list contexts, outermost first: `Some(n)` is the next ordinal
    // of an ordered list, `None` an unordered one. The stack depth gives
    // the nesting indent recorded on each item marker.
    let mut list_stack: Vec<Option<u64>> = Vec::new();
    let mut pending_item_marker: Option<String> = None;
    let mut pending_code_start_line = 0usize;
    // Dedicated buffers for definition lists so they never clobber an open
    // bullet list: titles render as their own rows, definitions as indented
    // rows, all folded into a plain list block.
    let mut def_items: Vec<ListItem> = Vec::new();
    let mut in_def_item = false;
    let mut def_lines: Vec<StyledLine> = Vec::new();
    let mut def_indent = false;
    let mut bold_depth = 0usize;
    let mut italic_depth = 0usize;
    let mut strike_depth = 0usize;
    let mut link_stack: Vec<String> = Vec::new();
    let mut table_headers: Vec<String> = Vec::new();
    let mut table_rows: Vec<Vec<String>> = Vec::new();
    let mut table_row: Vec<String> = Vec::new();
    let mut table_cell = String::new();
    let mut in_table_head = false;
    let mut in_table_cell = false;
    // Insertion index of each open block quote in `blocks`; closing a quote
    // wraps everything appended since that index.
    let mut quote_stack: Vec<usize> = Vec::new();

    let flush_line = |current: &mut Vec<StyledSpan>, lines: &mut Vec<StyledLine>| {
        if !current.is_empty() {
            lines.push(StyledLine {
                spans: std::mem::take(current),
            });
        }
    };

    let normalized = normalize_math_source(src);
    // Byte offset of each line start, for mapping event ranges to source
    // lines. Normalization preserves line count, so these lines align
    // with the stored source text lines.
    let mut line_starts: Vec<usize> = vec![0];
    for (offset, byte) in normalized.bytes().enumerate() {
        if byte == b'\n' {
            line_starts.push(offset + 1);
        }
    }
    let line_of = |offset: usize| -> usize {
        match line_starts.binary_search(&offset) {
            Ok(line) => line,
            Err(next) => next.saturating_sub(1),
        }
    };
    for (event, range) in Parser::new_ext(&normalized, parser_options()).into_offset_iter() {
        match event {
            Event::Start(tag) => match tag {
                Tag::Paragraph => {}
                Tag::Heading { level, .. } => {
                    let _ = level;
                }
                Tag::BlockQuote(_) => {
                    quote_stack.push(blocks.len());
                }
                Tag::CodeBlock(kind) => {
                    in_code = true;
                    pending_code_start_line = line_of(range.start);
                    code_language = match kind {
                        pulldown_cmark::CodeBlockKind::Fenced(lang) => {
                            let lang = lang.trim().to_string();
                            if lang.is_empty() {
                                None
                            } else {
                                Some(lang)
                            }
                        }
                        pulldown_cmark::CodeBlockKind::Indented => None,
                    };
                }
                Tag::List(first) => {
                    if list_stack.is_empty() {
                        list_items.clear();
                    }
                    list_stack.push(first);
                }
                Tag::Item => {
                    in_item = true;
                    item_lines.clear();
                    let depth = list_stack.len().saturating_sub(1);
                    let indent = "  ".repeat(depth);
                    pending_item_marker = Some(match list_stack.last_mut() {
                        Some(Some(next)) => {
                            let marker = format!("{indent}{next}. ");
                            *next += 1;
                            marker
                        }
                        _ => format!("{indent}- "),
                    });
                }
                Tag::DefinitionList => {
                    def_items.clear();
                }
                Tag::DefinitionListTitle => {
                    in_def_item = true;
                    def_lines.clear();
                    def_indent = false;
                }
                Tag::DefinitionListDefinition => {
                    in_def_item = true;
                    def_lines.clear();
                    def_indent = true;
                }
                Tag::FootnoteDefinition(label) => {
                    current.push(StyledSpan::text(format!("[^{label}]: "), StyleRole::Dim));
                }
                Tag::Emphasis => italic_depth += 1,
                Tag::Strong => bold_depth += 1,
                Tag::Strikethrough => strike_depth += 1,
                Tag::Link { dest_url, .. } => {
                    link_stack.push(dest_url.to_string());
                }
                Tag::Image { dest_url, .. } => {
                    link_stack.push(dest_url.to_string());
                }
                Tag::Table(_) => {
                    table_headers.clear();
                    table_rows.clear();
                }
                Tag::TableHead => {
                    in_table_head = true;
                }
                Tag::TableRow => {
                    table_row.clear();
                }
                Tag::TableCell => {
                    table_cell.clear();
                    in_table_cell = true;
                }
                _ => {}
            },
            Event::End(tag_end) => match tag_end {
                TagEnd::Paragraph => {
                    flush_line(&mut current, &mut lines);
                    if !lines.is_empty() {
                        blocks.push(DocBlock::Paragraph(std::mem::take(&mut lines)));
                    }
                }
                TagEnd::Heading(level) => {
                    flush_line(&mut current, &mut lines);
                    if !lines.is_empty() {
                        blocks.push(DocBlock::Heading {
                            level: level as u8,
                            lines: std::mem::take(&mut lines),
                        });
                    }
                }
                TagEnd::BlockQuote(_) => {
                    if let Some(start) = quote_stack.pop() {
                        let inner = blocks.split_off(start);
                        if !inner.is_empty() {
                            blocks.push(DocBlock::Quote(inner));
                        }
                    }
                }
                TagEnd::CodeBlock => {
                    in_code = false;
                    blocks.push(DocBlock::Code {
                        language: code_language.take(),
                        lines: std::mem::take(&mut code_lines),
                        start_line: pending_code_start_line,
                        end_line: line_of(range.end.saturating_sub(1)),
                    });
                }
                TagEnd::Item => {
                    flush_line(&mut current, &mut item_lines);
                    if !item_lines.is_empty() {
                        list_items.push(ListItem {
                            marker: pending_item_marker.take(),
                            lines: std::mem::take(&mut item_lines),
                        });
                    } else {
                        pending_item_marker = None;
                    }
                    in_item = false;
                }
                TagEnd::List(_) => {
                    list_stack.pop();
                    if !list_items.is_empty() {
                        blocks.push(DocBlock::List(std::mem::take(&mut list_items)));
                    }
                }
                TagEnd::DefinitionListTitle | TagEnd::DefinitionListDefinition => {
                    flush_line(&mut current, &mut def_lines);
                    if def_indent {
                        for line in &mut def_lines {
                            line.spans
                                .insert(0, StyledSpan::text("  ".to_string(), StyleRole::Dim));
                        }
                    }
                    if !def_lines.is_empty() {
                        def_items.push(ListItem {
                            marker: None,
                            lines: std::mem::take(&mut def_lines),
                        });
                    }
                    in_def_item = false;
                }
                TagEnd::DefinitionList => {
                    if !def_items.is_empty() {
                        blocks.push(DocBlock::List(std::mem::take(&mut def_items)));
                    }
                }
                TagEnd::Emphasis => {
                    italic_depth = italic_depth.saturating_sub(1);
                }
                TagEnd::Strong => {
                    bold_depth = bold_depth.saturating_sub(1);
                }
                TagEnd::Strikethrough => {
                    strike_depth = strike_depth.saturating_sub(1);
                }
                TagEnd::Link | TagEnd::Image => {
                    link_stack.pop();
                }
                TagEnd::TableHead => {
                    // The head row arrives as bare cells under the head
                    // wrapper (no row wrapper), so claim the accumulated
                    // cells here; with a row wrapper they were already
                    // taken and this is a no-op.
                    if in_table_head && !table_row.is_empty() {
                        table_headers = std::mem::take(&mut table_row);
                    }
                    in_table_head = false;
                }
                TagEnd::TableRow => {
                    if in_table_head {
                        table_headers = std::mem::take(&mut table_row);
                    } else if !table_row.is_empty() {
                        table_rows.push(std::mem::take(&mut table_row));
                    }
                }
                TagEnd::TableCell => {
                    in_table_cell = false;
                    table_row.push(std::mem::take(&mut table_cell));
                }
                TagEnd::Table => {
                    flush_line(&mut current, &mut lines);
                    if !lines.is_empty() {
                        blocks.push(DocBlock::Paragraph(std::mem::take(&mut lines)));
                    }
                    blocks.push(DocBlock::Table {
                        headers: std::mem::take(&mut table_headers),
                        rows: std::mem::take(&mut table_rows),
                    });
                }
                _ => {}
            },
            Event::Text(text) => {
                if in_code {
                    // A chunk ending in a newline yields a trailing empty
                    // part that is the line terminator, not a blank line:
                    // interior empty parts are real blank code lines.
                    let mut parts: Vec<&str> = text.split('\n').collect();
                    if text.ends_with('\n') {
                        parts.pop();
                    }
                    for part in parts {
                        code_lines.push(part.to_string());
                    }
                    continue;
                }
                if in_table_cell {
                    table_cell.push_str(&text);
                    continue;
                }
                let attrs = TextAttrs {
                    bold: bold_depth > 0,
                    italic: italic_depth > 0,
                    strikethrough: strike_depth > 0,
                    underline: !link_stack.is_empty(),
                };
                let role = if link_stack.is_empty() {
                    StyleRole::Text
                } else {
                    StyleRole::Link
                };
                let span = StyledSpan {
                    text: text.to_string(),
                    latex: None,
                    role,
                    fill: FillRole::None,
                    attrs,
                    link: link_stack.last().cloned(),
                };
                current.push(span);
            }
            Event::Code(code) => {
                if in_code {
                    code_lines.push(code.to_string());
                    continue;
                }
                if in_table_cell {
                    table_cell.push_str(&code);
                    continue;
                }
                current.push(StyledSpan {
                    text: code.to_string(),
                    latex: None,
                    role: StyleRole::Code,
                    fill: FillRole::Code,
                    attrs: TextAttrs::default(),
                    link: link_stack.last().cloned(),
                });
            }
            Event::Html(html) | Event::InlineHtml(html) => {
                current.push(StyledSpan::text(html.to_string(), StyleRole::Html));
            }
            Event::SoftBreak | Event::HardBreak => {
                // Inside a list item the line belongs to the item, not
                // the paragraph buffer: flushing to `lines` first would
                // drain the spans there and strand the rest of the item.
                if in_item {
                    flush_line(&mut current, &mut item_lines);
                } else if in_def_item {
                    flush_line(&mut current, &mut def_lines);
                } else {
                    flush_line(&mut current, &mut lines);
                }
            }
            Event::Rule => {
                flush_line(&mut current, &mut lines);
                blocks.push(DocBlock::Rule);
            }
            Event::FootnoteReference(name) => {
                current.push(StyledSpan::text(format!("[^{name}]"), StyleRole::Dim));
            }
            Event::TaskListMarker(checked) => {
                let marker = if checked { "[x] " } else { "[ ] " };
                current.push(StyledSpan::text(marker, StyleRole::Text));
            }
            Event::InlineMath(math) => {
                let display = latex_to_unicode(math.as_ref());
                current.push(StyledSpan::math(display, math.to_string()));
            }
            Event::DisplayMath(math) => {
                flush_line(&mut current, &mut lines);
                if !lines.is_empty() {
                    blocks.push(DocBlock::Paragraph(std::mem::take(&mut lines)));
                }
                let rendered = render_display_math(math.as_ref(), options.latex);
                blocks.push(DocBlock::Math(vec![StyledLine {
                    spans: vec![StyledSpan::math(rendered.text, math.to_string())],
                }]));
            }
        }
    }
    flush_line(&mut current, &mut lines);
    if !lines.is_empty() {
        blocks.push(DocBlock::Paragraph(lines));
    }
    if !item_lines.is_empty() {
        list_items.push(ListItem {
            marker: pending_item_marker.take(),
            lines: item_lines,
        });
    }
    if !list_items.is_empty() {
        blocks.push(DocBlock::List(list_items));
    }
    if !def_lines.is_empty() {
        def_items.push(ListItem {
            marker: None,
            lines: def_lines,
        });
    }
    if !def_items.is_empty() {
        blocks.push(DocBlock::List(def_items));
    }
    Document { blocks }
}

/// Plain-text view of a document, used as the wrap and headless ground truth.
pub fn document_plain_text(doc: &Document) -> String {
    let mut out = String::new();
    plain_blocks(&doc.blocks, &mut out);
    out
}

/// Append one line, separating it from prior output with a newline.
fn push_plain_line(out: &mut String, text: &str) {
    if !out.is_empty() && !out.ends_with('\n') {
        out.push('\n');
    }
    out.push_str(text);
}

/// Flatten a block sequence to plain text; block quotes recurse so the
/// quoted content stays in document order.
fn plain_blocks(blocks: &[DocBlock], out: &mut String) {
    for block in blocks {
        match block {
            DocBlock::Paragraph(lines) | DocBlock::Heading { lines, .. } => {
                for line in lines {
                    push_plain_line(out, &line.plain_text());
                }
            }
            DocBlock::Quote(inner) => {
                plain_blocks(inner, out);
            }
            DocBlock::Math(lines) => {
                for line in lines {
                    push_plain_line(out, &line.plain_text());
                }
            }
            DocBlock::Code { lines, .. } => {
                for raw in lines {
                    push_plain_line(out, raw);
                }
            }
            DocBlock::Rule => {
                if !out.is_empty() && !out.ends_with('\n') {
                    out.push('\n');
                }
            }
            DocBlock::List(items) => {
                for item in items {
                    for line in &item.lines {
                        push_plain_line(out, &line.plain_text());
                    }
                }
            }
            DocBlock::Table { headers, rows } => {
                if !headers.is_empty() {
                    push_plain_line(out, &headers.join(" | "));
                }
                for row in rows {
                    push_plain_line(out, &row.join(" | "));
                }
            }
        }
    }
}

/// Structured plain-text view of a document, used for copy payloads:
/// block structure is retained as a readable markdown subset, inline
/// markup is stripped, and layout decoration (math frames, thematic
/// widths, table padding) never enters the output. The result is
/// width-independent: the same document always yields the same lines.
pub fn document_copy_lines(doc: &Document) -> Vec<String> {
    copy_block_lines(&doc.blocks)
}

/// The copy projection joined into one payload string.
pub fn document_copy_text(doc: &Document) -> String {
    document_copy_lines(doc).join("\n")
}

/// Copy lines for a block sequence; sibling blocks are separated by
/// exactly one blank line.
fn copy_block_lines(blocks: &[DocBlock]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for block in blocks {
        if !out.is_empty() {
            out.push(String::new());
        }
        copy_one_block(block, &mut out);
    }
    out
}

fn copy_one_block(block: &DocBlock, out: &mut Vec<String>) {
    match block {
        DocBlock::Paragraph(lines) => {
            for line in lines {
                out.push(copy_line_text(line));
            }
        }
        DocBlock::Heading { level, lines } => {
            for (index, line) in lines.iter().enumerate() {
                let text = copy_line_text(line);
                if index == 0 {
                    out.push(format!("{} {text}", "#".repeat(*level as usize)));
                } else {
                    out.push(text);
                }
            }
        }
        DocBlock::Quote(inner) => {
            for line in copy_block_lines(inner) {
                if line.is_empty() {
                    out.push(">".to_string());
                } else {
                    out.push(format!("> {line}"));
                }
            }
        }
        DocBlock::Math(lines) => {
            for line in lines {
                out.push(copy_line_text(line));
            }
        }
        DocBlock::Code {
            language, lines, ..
        } => {
            out.push(format!("```{}", language.as_deref().unwrap_or("")));
            for raw in lines {
                out.push(raw.clone());
            }
            out.push("```".to_string());
        }
        DocBlock::Rule => out.push("---".to_string()),
        DocBlock::List(items) => {
            for item in items {
                let marker = item.marker.as_deref().unwrap_or("");
                let continuation = " ".repeat(display_width(marker));
                for (index, line) in item.lines.iter().enumerate() {
                    let text = copy_line_text(line);
                    if index == 0 {
                        out.push(format!("{marker}{text}"));
                    } else {
                        out.push(format!("{continuation}{text}"));
                    }
                }
            }
        }
        DocBlock::Table { headers, rows } => {
            let cols = if headers.is_empty() {
                rows.iter().map(|row| row.len()).max().unwrap_or(0)
            } else {
                headers.len()
            };
            if cols == 0 {
                return;
            }
            if !headers.is_empty() {
                out.push(pipe_row(headers, cols));
                out.push(format!("|{}", " --- |".repeat(cols)));
            }
            for row in rows {
                out.push(pipe_row(row, cols));
            }
        }
    }
}

/// One table row in pipe form with the column count fixed by the header.
fn pipe_row(cells: &[String], cols: usize) -> String {
    let mut padded: Vec<String> = cells.to_vec();
    padded.resize(cols, String::new());
    padded.truncate(cols);
    let body: Vec<String> = padded.iter().map(|cell| cell.replace('|', "\\|")).collect();
    format!("| {} |", body.join(" | "))
}

/// Plain text of one logical line with link targets retained: a run of
/// spans sharing one destination gains a ` (destination)` suffix unless
/// the destination merely repeats the text or is a page anchor.
fn copy_line_text(line: &StyledLine) -> String {
    let mut out = String::new();
    let mut index = 0usize;
    while index < line.spans.len() {
        let span = &line.spans[index];
        match &span.link {
            None => {
                out.push_str(&span.text);
                index += 1;
            }
            Some(dest) => {
                let mut run = String::new();
                while index < line.spans.len() && line.spans[index].link.as_ref() == Some(dest) {
                    run.push_str(&line.spans[index].text);
                    index += 1;
                }
                out.push_str(&run);
                if !dest.is_empty() && dest != &run && !dest.starts_with('#') {
                    out.push_str(&format!(" ({dest})"));
                }
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_source_yields_empty_document() {
        let doc = parse_document("");
        assert!(doc.is_empty());
    }

    #[test]
    fn inline_roles_keep_readable_text() {
        let doc = parse_document("**bold** and `code`");
        assert!(!doc.blocks.is_empty());
        let plain = document_plain_text(&doc);
        assert!(plain.contains("bold"));
        assert!(plain.contains("code"));
    }

    #[test]
    fn block_quote_becomes_a_quote_wrapping_its_blocks() {
        let doc = parse_document("> quoted note\n> continued line\n");
        assert_eq!(doc.blocks.len(), 1, "one top-level quote block");
        let DocBlock::Quote(inner) = &doc.blocks[0] else {
            panic!("expected a quote block, got {:?}", doc.blocks[0]);
        };
        let DocBlock::Paragraph(lines) = &inner[0] else {
            panic!("expected a paragraph inside the quote");
        };
        assert_eq!(lines.len(), 2, "the soft break keeps two logical lines");
        assert_eq!(document_plain_text(&doc), "quoted note\ncontinued line");
    }

    #[test]
    fn math_spans_keep_unicode_display_beside_raw_latex() {
        let doc = parse_document("Euler: $e^{i\\\\pi} + 1 = 0$ end\n");
        let mut found = false;
        for block in &doc.blocks {
            let DocBlock::Paragraph(lines) = block else {
                continue;
            };
            for line in lines {
                for span in &line.spans {
                    if let Some(latex) = &span.latex {
                        found = true;
                        assert!(!span.text.is_empty());
                        assert!(latex.contains('e'));
                    }
                }
            }
        }
        assert!(found, "inline math must produce a latex span");
        assert!(document_plain_text(&doc).contains('e'));
    }

    #[test]
    fn footnote_reference_renders_inline_marker() {
        let doc = parse_document("claim[^note] done\n\n[^note]: the proof\n");
        let plain = document_plain_text(&doc);
        assert!(plain.contains("[^note]"), "plain was {plain:?}");
    }

    #[test]
    fn definition_list_folds_into_list_rows() {
        let doc = parse_document("term\n: definition text\n");
        let kinds: Vec<&str> = doc
            .blocks
            .iter()
            .map(|block| match block {
                DocBlock::List(_) => "list",
                DocBlock::Paragraph(_) => "para",
                _ => "other",
            })
            .collect();
        assert!(
            kinds.contains(&"list"),
            "definition list must fold into a list block, got {kinds:?}"
        );
        assert!(document_plain_text(&doc).contains("definition text"));
    }

    #[test]
    fn code_block_records_language() {
        let doc = parse_document("```rust\nfn main() {}\n```");
        let found = doc.blocks.iter().any(|block| match block {
            DocBlock::Code { language, .. } => *language == Some("rust".to_string()),
            _ => false,
        });
        assert!(found);
    }

    #[test]
    fn wrap_respects_width_with_terminal_measure() {
        let line = StyledLine {
            spans: vec![StyledSpan::text("hello world", StyleRole::Text)],
        };
        let rows = wrap_line(&line, 5, terminal_cell_width);
        assert!(rows.len() >= 2);
        for row in rows {
            assert!(row.width(terminal_cell_width) <= 5);
        }
    }

    #[test]
    fn wrap_accepts_second_frontend_measure() {
        fn double_width(ch: char) -> usize {
            let _ = ch;
            2
        }
        let line = StyledLine {
            spans: vec![StyledSpan::text("abcd", StyleRole::Text)],
        };
        let rows = wrap_line(&line, 4, double_width);
        assert_eq!(rows.len(), 2);
    }

    #[test]
    fn mermaid_fences_keep_source_as_text_fallback() {
        let src = "```mermaid\ngraph TD; A-->B;\n```\n";
        let doc = parse_document(src);
        let found = doc.blocks.iter().any(|block| match block {
            DocBlock::Code {
                language, lines, ..
            } => {
                language.as_deref() == Some("mermaid")
                    && lines.iter().any(|line| line.contains("A-->B"))
            }
            _ => false,
        });
        assert!(found, "mermaid source must survive as text fallback");
        assert!(is_mermaid_block(Some("mermaid")));
        assert!(!is_mermaid_block(Some("rust")));
        assert!(document_plain_text(&doc).contains("A-->B"));
    }

    #[test]
    fn narrow_table_degrades_to_record_lines_within_width() {
        let headers = vec![
            "Name".to_string(),
            "Status".to_string(),
            "Owner".to_string(),
        ];
        let rows = vec![vec![
            "a-very-long-name".to_string(),
            "running".to_string(),
            "someone".to_string(),
        ]];
        let lines = wrap_table(&headers, &rows, 20, terminal_cell_width);
        let texts: Vec<String> = lines.iter().map(|line| line.plain_text()).collect();
        assert!(
            texts
                .iter()
                .any(|line| line.contains("Name: a-very-long-na")),
            "{texts:?}"
        );
        for line in &texts {
            assert!(
                display_width(line) <= 20,
                "over-wide line {line:?} in {texts:?}"
            );
        }
    }

    #[test]
    fn headed_table_records_are_width_independent() {
        // Record form is the only headed form: the same cells appear at
        // any width, only wrapping changes; no aligned separator rows.
        let headers = vec!["Name".to_string(), "Status".to_string()];
        let rows = vec![vec!["alpha".to_string(), "running".to_string()]];
        for width in [20usize, 80, 400] {
            let lines = wrap_table(&headers, &rows, width, terminal_cell_width);
            let texts: Vec<String> = lines.iter().map(|line| line.plain_text()).collect();
            assert!(
                texts.iter().any(|line| line.contains("Name: alpha")),
                "width {width}: {texts:?}"
            );
            assert!(
                texts.iter().any(|line| line.contains("Status: running")),
                "width {width}: {texts:?}"
            );
            assert!(
                texts
                    .iter()
                    .all(|line| !line.contains('├') && !line.contains('│')),
                "width {width} must not emit aligned rows: {texts:?}"
            );
        }
    }

    #[test]
    fn display_width_measures_graphemes_not_chars() {
        assert_eq!(display_width("\u{4f60}\u{597d}"), 4);
        assert_eq!(display_width("e\u{301}"), 1);
        // ZWJ family emoji is one grapheme of display width 2.
        assert_eq!(
            display_width("\u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467}"),
            2
        );
    }

    #[test]
    fn normalized_math_parses_like_canonical_form() {
        use super::super::math::normalize_math_source;
        use super::super::render_options::{LatexMode, RenderOptions};
        let raw = "\\[x^2\\] and \\begin{equation}y\\end{equation}\n";
        let normalized = normalize_math_source(raw);
        let from_raw = parse_document(raw);
        let from_normalized = parse_document(&normalized);
        assert_eq!(
            document_plain_text(&from_raw),
            document_plain_text(&from_normalized)
        );
        let options = RenderOptions::with_modes(
            super::super::render_options::SpacingMode::Compact,
            super::super::render_options::ChartMode::Text,
            LatexMode::TexImage,
        );
        let with_image = parse_document_with_options("$$x^2$$", &options);
        let plain = document_plain_text(&with_image);
        assert!(
            plain.contains("x"),
            "tex-image fallback stays readable: {plain:?}"
        );
    }

    #[test]
    fn copy_projection_keeps_block_structure_and_blank_lines() {
        let src = "# Title\n\nA **bold** [link](https://example.com) line\n\n- one\n- two\n\n```rust\nfn main() {\n\n    x();\n}\n```\n\n---\n";
        let doc = parse_document(src);
        assert_eq!(
            document_copy_lines(&doc),
            vec![
                "# Title",
                "",
                "A bold link (https://example.com) line",
                "",
                "- one",
                "- two",
                "",
                "```rust",
                "fn main() {",
                "",
                "    x();",
                "}",
                "```",
                "",
                "---",
            ]
        );
    }

    #[test]
    fn copy_projection_numbers_ordered_and_task_lists() {
        let src = "3. a\n4. b\n\n- [ ] todo\n- [x] done\n";
        let doc = parse_document(src);
        assert_eq!(
            document_copy_lines(&doc),
            vec!["3. a", "4. b", "", "- [ ] todo", "- [x] done"]
        );
    }

    #[test]
    fn copy_projection_renders_tables_as_pipes() {
        let src = "| A | B |\n|---|---|\n| 1 | 2 |\n";
        let doc = parse_document(src);
        assert_eq!(
            document_copy_lines(&doc),
            vec!["| A | B |", "| --- | --- |", "| 1 | 2 |"]
        );
    }

    #[test]
    fn copy_projection_prefixes_quote_blank_lines() {
        let doc = parse_document("> a\n>\n> b\n");
        assert_eq!(document_copy_lines(&doc), vec!["> a", ">", "> b"]);
    }

    #[test]
    fn code_block_lines_carry_source_spans() {
        let doc = parse_document("intro\n```rust\nlet a = 1;\n```\n");
        let spans: Vec<(usize, usize)> = doc
            .blocks
            .iter()
            .filter_map(|block| match block {
                DocBlock::Code {
                    start_line,
                    end_line,
                    ..
                } => Some((*start_line, *end_line)),
                _ => None,
            })
            .collect();
        assert_eq!(spans, vec![(1, 3)]);
    }
}
