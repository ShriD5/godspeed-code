//! Clipboard text for a rendered Markdown table: GFM Markdown, CSV, and
//! space-aligned columns for chat apps.

use unicode_width::UnicodeWidthStr;

use super::parser::{InlineRun, InlineStyle, TableAlign};

/// The clipboard formats a table offers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TableCopyFormat {
    Markdown,
    Csv,
    /// Space-aligned columns in a code fence, which chat apps show monospaced.
    Chat,
}

impl TableCopyFormat {
    pub const ALL: [TableCopyFormat; 3] = [Self::Markdown, Self::Csv, Self::Chat];

    pub fn label(self) -> &'static str {
        match self {
            Self::Markdown => "Markdown",
            Self::Csv => "CSV",
            Self::Chat => "Text",
        }
    }

    pub fn tooltip(self) -> &'static str {
        match self {
            Self::Markdown => "Copy as Markdown",
            Self::Csv => "Copy as CSV",
            Self::Chat => "Copy as aligned text for chat apps",
        }
    }
}

pub fn table_text(
    header: &[Vec<InlineRun>],
    rows: &[Vec<Vec<InlineRun>>],
    align: &[TableAlign],
    format: TableCopyFormat,
) -> String {
    match format {
        TableCopyFormat::Markdown => table_markdown(header, rows, align),
        TableCopyFormat::Csv => table_csv(header, rows),
        TableCopyFormat::Chat => table_for_chat(header, rows, align),
    }
}

/// Every row (header first) as cell strings, padded to one column count.
fn grid(
    header: &[Vec<InlineRun>],
    rows: &[Vec<Vec<InlineRun>>],
    cell: impl Fn(&[InlineRun]) -> String,
) -> Vec<Vec<String>> {
    let columns = rows
        .iter()
        .map(Vec::len)
        .chain(std::iter::once(header.len()))
        .max()
        .unwrap_or(0);
    std::iter::once(header)
        .chain(rows.iter().map(Vec::as_slice))
        .map(|row| {
            (0..columns)
                .map(|c| row.get(c).map(|runs| cell(runs)).unwrap_or_default())
                .collect()
        })
        .collect()
}

/// What a reader sees in a cell, on one line.
fn plain_cell(runs: &[InlineRun]) -> String {
    let text: String = runs
        .iter()
        .map(|run| {
            if run.style.math {
                format!("${}$", run.text)
            } else {
                run.text.clone()
            }
        })
        .collect();
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn table_markdown(
    header: &[Vec<InlineRun>],
    rows: &[Vec<Vec<InlineRun>>],
    align: &[TableAlign],
) -> String {
    let grid = grid(header, rows, markdown_cell);
    let Some((head, body)) = grid.split_first() else {
        return String::new();
    };
    if head.is_empty() {
        return String::new();
    }
    let line = |cells: &[String]| format!("| {} |", cells.join(" | "));
    let rule: Vec<String> = (0..head.len())
        .map(|c| {
            match align.get(c).copied().unwrap_or_default() {
                TableAlign::Left => "---",
                TableAlign::Center => ":---:",
                TableAlign::Right => "---:",
            }
            .to_string()
        })
        .collect();
    std::iter::once(line(head))
        .chain(std::iter::once(line(&rule)))
        .chain(body.iter().map(|row| line(row)))
        .collect::<Vec<_>>()
        .join("\n")
}

fn markdown_cell(runs: &[InlineRun]) -> String {
    let mut out = String::new();
    for run in runs {
        let text = run.text.replace(['\n', '\r'], " ");
        out.push_str(&markdown_run(&text, &run.style));
    }
    out.trim().to_string()
}

fn markdown_run(text: &str, style: &InlineStyle) -> String {
    if let Some(image) = &style.image {
        return format!(
            "![{}]({})",
            escape_prose(&image.alt),
            image.source.replace('|', "\\|")
        );
    }
    if style.math {
        return format!("${}$", text.replace('|', "\\|"));
    }
    let mut body = if style.code {
        code_span(text)
    } else {
        escape_prose(text)
    };
    if style.strikethrough {
        body = format!("~~{body}~~");
    }
    if style.italic {
        body = format!("*{body}*");
    }
    if style.bold {
        body = format!("**{body}**");
    }
    match &style.link {
        Some(url) if url == text && !style.code => url.replace('|', "\\|"),
        Some(url) => format!("[{body}]({})", url.replace('|', "\\|")),
        None => body,
    }
}

/// A code span whose fence outruns any backticks inside it. GFM tables need
/// `\|` even inside code.
fn code_span(text: &str) -> String {
    let longest = text.split(|c| c != '`').map(str::len).max().unwrap_or(0);
    let fence = "`".repeat(longest + 1);
    let pad = if text.starts_with('`') || text.ends_with('`') {
        " "
    } else {
        ""
    };
    format!("{fence}{pad}{}{pad}{fence}", text.replace('|', "\\|"))
}

fn escape_prose(text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::with_capacity(text.len());
    for (i, &c) in chars.iter().enumerate() {
        let escape = match c {
            '\\' | '*' | '`' | '[' | ']' | '~' | '|' | '<' => true,
            // An underscore inside a word never starts emphasis.
            '_' => {
                let word = |c: Option<&char>| c.is_some_and(|c| c.is_alphanumeric());
                !(word(i.checked_sub(1).and_then(|p| chars.get(p))) && word(chars.get(i + 1)))
            }
            _ => false,
        };
        if escape {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

fn table_csv(header: &[Vec<InlineRun>], rows: &[Vec<Vec<InlineRun>>]) -> String {
    grid(header, rows, plain_cell)
        .iter()
        .map(|row| {
            row.iter()
                .map(|cell| csv_field(cell))
                .collect::<Vec<_>>()
                .join(",")
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn csv_field(cell: &str) -> String {
    if cell.contains([',', '"', '\n', '\r']) || cell.trim() != cell {
        format!("\"{}\"", cell.replace('"', "\"\""))
    } else {
        cell.to_string()
    }
}

fn table_for_chat(
    header: &[Vec<InlineRun>],
    rows: &[Vec<Vec<InlineRun>>],
    align: &[TableAlign],
) -> String {
    let grid = grid(header, rows, plain_cell);
    let Some((head, body)) = grid.split_first() else {
        return String::new();
    };
    if head.is_empty() {
        return String::new();
    }
    let widths: Vec<usize> = (0..head.len())
        .map(|c| {
            grid.iter()
                .map(|row| row[c].width())
                .max()
                .unwrap_or(0)
                .max(1)
        })
        .collect();
    let line = |cells: &[String]| {
        cells
            .iter()
            .zip(&widths)
            .enumerate()
            .map(|(c, (cell, &width))| pad(cell, width, align.get(c).copied().unwrap_or_default()))
            .collect::<Vec<_>>()
            .join("  ")
            .trim_end()
            .to_string()
    };
    let rule = widths
        .iter()
        .map(|&width| "-".repeat(width))
        .collect::<Vec<_>>()
        .join("  ");
    let aligned = std::iter::once(line(head))
        .chain(std::iter::once(rule))
        .chain(body.iter().map(|row| line(row)))
        .collect::<Vec<_>>()
        .join("\n");
    let longest = aligned.split(|c| c != '`').map(str::len).max().unwrap_or(0);
    let fence = "`".repeat((longest + 1).max(3));
    format!("{fence}\n{aligned}\n{fence}")
}

fn pad(cell: &str, width: usize, align: TableAlign) -> String {
    let gap = width.saturating_sub(cell.width());
    match align {
        TableAlign::Left => format!("{cell}{}", " ".repeat(gap)),
        TableAlign::Right => format!("{}{cell}", " ".repeat(gap)),
        TableAlign::Center => {
            let left = gap / 2;
            format!("{}{cell}{}", " ".repeat(left), " ".repeat(gap - left))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::markdown::{Block, parse_full};

    fn copy(source: &str, format: TableCopyFormat) -> String {
        let tree = parse_full(source);
        let Block::Table {
            header,
            rows,
            align,
        } = &tree.blocks[0].block
        else {
            panic!("not a table: {source}");
        };
        table_text(header, rows, align, format)
    }

    #[test]
    fn markdown_copy_keeps_inline_markup_alignment_and_escaped_pipes() {
        let source = "| Name | Notes | Size |\n|:--|:-:|--:|\n| **core** | `a \\| b` and [docs](https://x.dev) | 12 |\n| *ui* | snake_case * star | 3 |";
        assert_eq!(
            copy(source, TableCopyFormat::Markdown),
            "| Name | Notes | Size |\n| --- | :---: | ---: |\n| **core** | `a \\| b` and [docs](https://x.dev) | 12 |\n| *ui* | snake_case \\* star | 3 |"
        );
    }

    #[test]
    fn markdown_copy_round_trips_through_the_parser() {
        let source = "| A | B |\n|---|---|\n| `x` | ~~y~~ |\n| https://a.dev | $x^2$ |";
        let copied = copy(source, TableCopyFormat::Markdown);
        assert_eq!(
            parse_full(&copied).blocks[0].block,
            parse_full(source).blocks[0].block
        );
    }

    #[test]
    fn csv_copy_quotes_only_fields_that_need_it_and_fills_ragged_rows() {
        let source = "| City | Note |\n|---|---|\n| Paris, FR | say \"hi\" |\n| Oslo |";
        assert_eq!(
            copy(source, TableCopyFormat::Csv),
            "City,Note\n\"Paris, FR\",\"say \"\"hi\"\"\"\nOslo,"
        );
    }

    #[test]
    fn chat_copy_aligns_columns_by_display_width_inside_a_fence() {
        let source = "| Item | Count |\n|---|--:|\n| 東京 | 3 |\n| apples | 120 |";
        assert_eq!(
            copy(source, TableCopyFormat::Chat),
            "```\nItem    Count\n------  -----\n東京        3\napples    120\n```"
        );
    }

    #[test]
    fn chat_copy_fence_outruns_backticks_in_cells() {
        let copied = copy("| A |\n|---|\n| ```` |", TableCopyFormat::Chat);
        assert!(copied.starts_with("`````\n"), "{copied}");
        assert!(copied.ends_with("\n`````"), "{copied}");
    }
}
