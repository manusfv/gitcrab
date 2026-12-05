//! Presentation model for Git unified patches, with line numbers in each blob.

/// A source line or a metadata row in a unified patch.
#[derive(serde::Serialize, serde::Deserialize, Clone, Debug)]
pub struct Line {
    /// One-based line number in the old blob, when present on this side.
    pub old: Option<usize>,
    /// One-based line number in the new blob, when present on this side.
    pub new: Option<usize>,
    /// Patch line including its prefix and excluding the line ending.
    pub text: String,
    /// Diff marker for source lines, `@` for headers, or `\` for newline notices.
    pub kind: char,
    /// UTF-8 byte ranges into [`Self::text`]. Highlights are omitted from serialization.
    #[serde(skip)]
    pub highlights: Vec<crate::highlight::Span>,
}

/// Parses a Git unified patch into numbered source rows and unnumbered headers.
///
/// The input must use Git's standard one-byte source line prefixes (` `, `+`, `-`).
///
/// # Panics
///
/// Panics if a line in a hunk starts with a multibyte character in place of a
/// patch prefix.
pub fn parse(patch: &str) -> Vec<Line> {
    let (mut old, mut new) = (0, 0);
    let mut in_hunk = false;
    patch
        .lines()
        .map(|text| {
            let kind = if text.starts_with("@@ ") {
                let fields: Vec<_> = text.split_whitespace().collect();
                old = fields
                    .get(1)
                    .and_then(|x| x.trim_start_matches('-').split(',').next()?.parse().ok())
                    .unwrap_or(0);
                new = fields
                    .get(2)
                    .and_then(|x| x.trim_start_matches('+').split(',').next()?.parse().ok())
                    .unwrap_or(0);
                in_hunk = true;
                '@'
            } else if text.starts_with("diff --git ") {
                in_hunk = false;
                '@'
            } else if in_hunk {
                text.chars().next().unwrap_or(' ')
            } else {
                '@'
            };
            let (o, n) = match kind {
                '+' => {
                    let n = new;
                    new += 1;
                    (None, Some(n))
                }
                '-' => {
                    let o = old;
                    old += 1;
                    (Some(o), None)
                }
                ' ' => {
                    let (o, n) = (old, new);
                    old += 1;
                    new += 1;
                    (Some(o), Some(n))
                }
                _ => (None, None),
            };
            Line {
                old: o,
                new: n,
                text: text.into(),
                kind,
                highlights: if kind != '@' && !text.is_empty() {
                    crate::highlight::spans(&text[1..])
                        .into_iter()
                        .map(|mut s| {
                            s.start += 1;
                            s.end += 1;
                            s
                        })
                        .collect()
                } else {
                    vec![]
                },
            }
        })
        .collect()
}
/// Zero-based indices into the unified lines for the Before and After cells.
///
/// A missing index represents an empty cell.
pub type SplitRow = (Option<usize>, Option<usize>);

/// Prepared unified and split layouts for the same patch.
#[derive(serde::Serialize, serde::Deserialize, Clone, Debug)]
pub struct Content {
    pub lines: Vec<Line>,
    pub split: Vec<SplitRow>,
    /// Longest patch line in bytes, capped at [`MAX_SHOWN_BYTES`] for width estimation.
    pub columns: usize,
    /// Zero-based hunk header rows in the unified layout.
    pub hunk_rows: Vec<usize>,
    /// Zero-based hunk header rows in the split layout.
    pub split_hunk_rows: Vec<usize>,
}

/// Builds the split layout and hunk navigation indices for parsed patch lines.
pub fn prepare(lines: Vec<Line>) -> Content {
    let split = split(&lines);
    let columns = lines
        .iter()
        .map(|line| line.text.len().min(MAX_SHOWN_BYTES))
        .max()
        .unwrap_or(0);
    let hunk_rows = lines
        .iter()
        .enumerate()
        .filter_map(|(row, line)| line.text.starts_with("@@ ").then_some(row))
        .collect();
    let split_hunk_rows = split
        .iter()
        .enumerate()
        .filter_map(|(row, (left, _))| {
            left.is_some_and(|index| lines[index].text.starts_with("@@ "))
                .then_some(row)
        })
        .collect();
    Content {
        lines,
        split,
        columns,
        hunk_rows,
        split_hunk_rows,
    }
}

/// Pairs removals with additions within each contiguous block of changed lines.
///
/// Context and metadata appear in both panes. Unpaired changes leave an empty
/// cell on the opposite side.
pub fn split(lines: &[Line]) -> Vec<SplitRow> {
    let mut result = Vec::new();
    let mut i = 0;
    while i < lines.len() {
        if matches!(lines[i].kind, '+' | '-') {
            let (mut removed, mut added) = (Vec::new(), Vec::new());
            while i < lines.len() && matches!(lines[i].kind, '+' | '-') {
                if lines[i].kind == '-' {
                    removed.push(i);
                } else {
                    added.push(i);
                }
                i += 1;
            }
            for j in 0..removed.len().max(added.len()) {
                result.push((removed.get(j).copied(), added.get(j).copied()));
            }
        } else {
            result.push((Some(i), Some(i)));
            i += 1;
        }
    }
    result
}

/// Pane of a split layout.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Side {
    Before,
    #[default]
    After,
}

/// Copies source text from a zero-based range of visible rows.
///
/// With a split layout, `split` names the rows and the pane to copy from.
/// Headers, missing cells and out-of-range rows are skipped. Source lines lose
/// their diff prefix and are joined with newlines. An empty result means there
/// is nothing to copy, and callers should leave the clipboard unchanged.
pub fn copy_source(
    lines: &[Line],
    split: Option<(&[SplitRow], Side)>,
    rows: std::ops::Range<usize>,
) -> String {
    rows.filter_map(|row| {
        let line = match split {
            Some((split, Side::Before)) => lines.get(split.get(row)?.0?),
            Some((split, Side::After)) => lines.get(split.get(row)?.1?),
            None => lines.get(row),
        }?;
        matches!(line.kind, ' ' | '+' | '-').then_some(())?;
        line.text.get(1..)
    })
    .collect::<Vec<_>>()
    .join("\n")
}

/// Copies the selected rows as patch text, keeping `+`, `-` and context markers.
///
/// Hunk headers and newline notices inside the selection are kept, so a
/// selection that starts at a header is a readable patch fragment. Split rows
/// contribute both cells once, in patch order.
pub fn copy_patch(
    lines: &[Line],
    split: Option<&[SplitRow]>,
    rows: std::ops::Range<usize>,
) -> String {
    let mut indices: Vec<usize> = match split {
        Some(split) => rows
            .filter_map(|row| split.get(row))
            .flat_map(|(before, after)| [*before, *after])
            .flatten()
            .collect(),
        None => rows.filter(|row| *row < lines.len()).collect(),
    };
    indices.sort_unstable();
    indices.dedup();
    indices
        .into_iter()
        .filter_map(|index| lines.get(index))
        .filter(|line| matches!(line.kind, ' ' | '+' | '-' | '\\') || line.text.starts_with("@@ "))
        .map(|line| line.text.as_str())
        .collect::<Vec<_>>()
        .join("\n")
}

/// Added and removed lines shown in a range of displayed rows, as indices
/// into [`Content::lines`] in patch order. Split rows contribute both cells.
pub fn selected_changes(
    content: &Content,
    split: bool,
    rows: std::ops::Range<usize>,
) -> Vec<usize> {
    let mut indices: Vec<usize> = if split {
        rows.filter_map(|row| content.split.get(row))
            .flat_map(|(before, after)| [*before, *after])
            .flatten()
            .collect()
    } else {
        rows.filter(|row| *row < content.lines.len()).collect()
    };
    indices.sort_unstable();
    indices.dedup();
    indices.retain(|&index| matches!(content.lines[index].kind, '+' | '-'));
    indices
}

/// Zero-based hunk that contains a line of [`Content::lines`].
pub fn hunk_of(content: &Content, line: usize) -> Option<usize> {
    content
        .hunk_rows
        .partition_point(|&row| row <= line)
        .checked_sub(1)
}

/// Splits a hunk header into its line ranges and the enclosing-scope text
/// Git adds after the closing `@@`, such as a function signature.
///
/// ```
/// use gitcrab_core::diff::hunk_header_parts;
///
/// assert_eq!(hunk_header_parts("@@ -1,2 +1,3 @@ fn main() {"), ("-1,2 +1,3", "fn main() {"));
/// assert_eq!(hunk_header_parts("@@ -1 +1 @@"), ("-1 +1", ""));
/// ```
pub fn hunk_header_parts(header: &str) -> (&str, &str) {
    let body = header.strip_prefix("@@ ").unwrap_or(header);
    match body.split_once(" @@") {
        Some((ranges, context)) => (ranges, context.trim()),
        None => (body, ""),
    }
}

/// Longest part of a line shown or wrapped, in bytes. Longer text is cut.
pub const MAX_SHOWN_BYTES: usize = 8192;

/// A line's source text as shown, without its diff marker and cut to
/// [`MAX_SHOWN_BYTES`] at a character boundary. Also returns the marker's
/// length, so highlight offsets can be shifted to the shown text.
pub fn shown_text(line: &Line) -> (usize, &str) {
    let mut end = line.text.len().min(MAX_SHOWN_BYTES);
    while !line.text.is_char_boundary(end) {
        end -= 1;
    }
    let prefix = usize::from(matches!(line.kind, ' ' | '+' | '-') && end > 0);
    (prefix, &line.text[prefix..end])
}

/// Columns a character takes in a monospaced code font. Tabs count as four, and
/// East Asian wide characters and emoji as two.
fn char_columns(c: char) -> usize {
    match c as u32 {
        0x09 => 4,
        0x1100..=0x115F
        | 0x2E80..=0xA4CF
        | 0xAC00..=0xD7A3
        | 0xF900..=0xFAFF
        | 0xFE30..=0xFE4F
        | 0xFF00..=0xFF60
        | 0xFFE0..=0xFFE6
        | 0x1F300..=0x1FAFF
        | 0x20000..=0x3FFFD => 2,
        _ => 1,
    }
}

/// Splits `text` into byte ranges at most `columns` wide, breaking at any
/// character as GitHub Desktop's split diff does. Empty text is one empty range.
///
/// ```
/// use gitcrab_core::diff::wrap_ranges;
///
/// assert_eq!(wrap_ranges("abcde", 2), [0..2, 2..4, 4..5]);
/// // Each of these characters is three bytes and two columns wide.
/// assert_eq!(wrap_ranges("日本語", 4), [0..6, 6..9]);
/// assert_eq!(wrap_ranges("", 4), [0..0]);
/// ```
pub fn wrap_ranges(text: &str, columns: usize) -> Vec<std::ops::Range<usize>> {
    let columns = columns.max(1);
    let mut ranges = Vec::new();
    let (mut start, mut width) = (0, 0);
    for (index, c) in text.char_indices() {
        let w = char_columns(c);
        if width + w > columns && index > start {
            ranges.push(start..index);
            (start, width) = (index, 0);
        }
        width += w;
    }
    ranges.push(start..text.len());
    ranges
}

/// Displayed rows laid out as the visual rows a diff list draws.
///
/// Each hunk header after the first is preceded by a blank gap row, which
/// is its segment 0. In Split, each row also becomes as many visual rows as
/// its taller side needs once wrapped, so both sides stay aligned.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Wrap {
    /// Columns of source text each side shows per visual row. It is
    /// `usize::MAX` in Unified, which never wraps.
    pub columns: usize,
    /// First visual row of each displayed row, followed by the total.
    starts: Vec<usize>,
}

impl Wrap {
    /// Wraps the split layout of `content` to `columns` per side. Hunk headers
    /// stay one row and are truncated instead.
    pub fn split(content: &Content, columns: usize) -> Self {
        let segments = |index: Option<usize>| {
            index.map_or(1, |i| {
                let line = &content.lines[i];
                if line.text.starts_with("@@ ") {
                    1
                } else {
                    wrap_ranges(shown_text(line).1, columns).len()
                }
            })
        };
        Self::new(
            columns,
            content
                .split
                .iter()
                .map(|(before, after)| segments(*before).max(segments(*after))),
            &content.split_hunk_rows,
        )
    }

    /// The unified layout of `content`, with one visual row per line.
    pub fn unified(content: &Content) -> Self {
        Self::new(
            usize::MAX,
            std::iter::repeat_n(1, content.lines.len()),
            &content.hunk_rows,
        )
    }

    fn new(columns: usize, segments: impl Iterator<Item = usize>, hunk_rows: &[usize]) -> Self {
        let mut starts = Vec::with_capacity(segments.size_hint().0 + 1);
        let mut total = 0;
        for (row, segments) in segments.enumerate() {
            starts.push(total);
            total += segments;
            // Headers are two rows tall, and later ones get a gap row above.
            if hunk_rows.binary_search(&row).is_ok() {
                total += if row > 0 { 2 } else { 1 };
            }
        }
        starts.push(total);
        Self { columns, starts }
    }

    /// Whether a visual row is the blank gap above a hunk header.
    pub fn is_gap(&self, visual: usize, hunk_rows: &[usize]) -> bool {
        let (row, segment) = self.locate(visual);
        row > 0 && segment == 0 && hunk_rows.binary_search(&row).is_ok()
    }

    /// Number of visual rows.
    pub fn rows(&self) -> usize {
        self.starts.last().copied().unwrap_or(0)
    }

    /// First visual row of a split row.
    pub fn first(&self, row: usize) -> usize {
        self.starts[row.min(self.starts.len() - 1)]
    }

    /// The split row a visual row belongs to and its wrapped segment.
    pub fn locate(&self, visual: usize) -> (usize, usize) {
        let row = self
            .starts
            .partition_point(|&start| start <= visual)
            .saturating_sub(1)
            .min(self.starts.len().saturating_sub(2));
        (row, visual.saturating_sub(self.starts[row]))
    }
}

/// Comparable identity of each displayed row, used to follow a selection
/// when the patch is replaced.
pub fn row_keys(content: &Content, split: bool) -> Vec<(Option<&str>, Option<&str>)> {
    let text = |index: Option<usize>| index.map(|i| content.lines[i].text.as_str());
    if split {
        content
            .split
            .iter()
            .map(|(before, after)| (text(*before), text(*after)))
            .collect()
    } else {
        content
            .lines
            .iter()
            .map(|line| (Some(line.text.as_str()), None))
            .collect()
    }
}

/// Finds a selected run of rows again after the patch changed.
///
/// Returns the occurrence of the same rows nearest to the old position, or
/// `None` when the selected text no longer appears, so the caller clears the
/// selection instead of highlighting different lines.
pub fn reanchor<T: PartialEq>(
    old: &[T],
    new: &[T],
    range: std::ops::Range<usize>,
) -> Option<std::ops::Range<usize>> {
    let selected = old.get(range.clone()).filter(|rows| !rows.is_empty())?;
    let len = selected.len();
    (0..=new.len().checked_sub(len)?)
        .filter(|&start| &new[start..start + len] == selected)
        .min_by_key(|&start| start.abs_diff(range.start))
        .map(|start| start..start + len)
}

/// The hunk shown at the top of the diff viewport and where the arrows lead.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HunkPosition {
    /// Zero-based hunk the reader is in.
    pub current: usize,
    /// Hunk the Previous control scrolls to.
    pub previous: Option<usize>,
    /// Hunk the Next control scrolls to.
    pub next: Option<usize>,
}

/// Locates the reader among hunk header rows from the visible rows
/// `top_row..=bottom_row`.
///
/// `cursor` is the hunk the arrows last moved to. While its header is on
/// screen it stays current, so the arrows step through hunks even when the
/// list cannot scroll to put them at the top. Otherwise the hunk at the top
/// is current, or the last one when the list is scrolled to the end
/// (`at_end`) with its header on screen. Previous then returns to the
/// current hunk's header when the reader has scrolled past it.
pub fn hunk_position(
    rows: &[usize],
    top_row: usize,
    bottom_row: usize,
    at_end: bool,
    cursor: Option<usize>,
) -> Option<HunkPosition> {
    let last = rows.len().checked_sub(1)?;
    let around = |current: usize, previous| HunkPosition {
        current,
        previous,
        next: (current < last).then_some(current + 1),
    };
    if let Some(cursor) = cursor.filter(|&c| c <= last && (top_row..=bottom_row).contains(&rows[c]))
    {
        return Some(around(cursor, cursor.checked_sub(1)));
    }
    let mut current = rows.iter().rposition(|row| *row <= top_row).unwrap_or(0);
    if at_end && rows[last] >= top_row {
        current = last;
    }
    let previous = if top_row > rows[current] {
        Some(current)
    } else {
        current.checked_sub(1)
    };
    Some(around(current, previous))
}

/// Byte ranges in `text` that match `query`, ignoring case as
/// [`find_rows`] does.
pub fn match_ranges(text: &str, query: &str) -> Vec<std::ops::Range<usize>> {
    let query = query.trim().to_lowercase();
    let lower = text.to_lowercase();
    // shortcut: offsets come from the lowercased text, so a line whose case
    // folding changes its byte length gets no inline marks. Map offsets per
    // character if that turns up in practice.
    if query.is_empty() || lower.len() != text.len() {
        return vec![];
    }
    lower
        .match_indices(&query)
        .map(|(start, _)| start..start + query.len())
        .collect()
}

/// Lists displayed rows whose text contains `query`, ignoring case.
///
/// Source rows are matched without their diff marker. Hunk headers are
/// searched too. A split row matches when either cell does.
pub fn find_rows(lines: &[Line], split: Option<&[SplitRow]>, query: &str) -> Vec<usize> {
    let query = query.trim().to_lowercase();
    if query.is_empty() {
        return vec![];
    }
    let matches = |index: Option<usize>| {
        index.and_then(|i| lines.get(i)).is_some_and(|line| {
            let text = if matches!(line.kind, ' ' | '+' | '-') {
                line.text.get(1..).unwrap_or_default()
            } else {
                line.text.as_str()
            };
            text.to_lowercase().contains(&query)
        })
    };
    match split {
        Some(split) => split
            .iter()
            .enumerate()
            .filter(|(_, (before, after))| matches(*before) || matches(*after))
            .map(|(row, _)| row)
            .collect(),
        None => (0..lines.len()).filter(|&row| matches(Some(row))).collect(),
    }
}

/// What a comparison can show, decided by the worker before display.
#[derive(serde::Serialize, serde::Deserialize, Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Preview {
    /// A text patch with hunks.
    #[default]
    Text,
    /// Git reports a binary change and has no text preview.
    Binary,
    /// Only the path changed. The contents are identical.
    Renamed,
    /// Only the file mode changed.
    ModeChange,
    /// A new file with no content.
    EmptyAdded,
    /// A removed file that had no content.
    EmptyDeleted,
    /// The patch is larger than the preview limits.
    Oversized,
    /// Git reports no change on this side.
    NoChanges,
}

impl Preview {
    /// Whether Unified and Split layouts apply to this comparison.
    pub fn has_layout(self) -> bool {
        self == Self::Text
    }
}

/// Classifies a Git patch. `fits` is false when the patch exceeds preview limits.
pub fn classify(patch: &str, fits: bool) -> Preview {
    if !fits {
        return Preview::Oversized;
    }
    if patch.trim().is_empty() {
        return Preview::NoChanges;
    }
    let has = |prefix: &str| patch.lines().any(|line| line.starts_with(prefix));
    if has("@@ ") {
        Preview::Text
    } else if has("Binary files ") || has("GIT binary patch") {
        Preview::Binary
    } else if has("rename to ") || has("copy to ") {
        Preview::Renamed
    } else if has("new file mode ") {
        Preview::EmptyAdded
    } else if has("deleted file mode ") {
        Preview::EmptyDeleted
    } else if has("new mode ") {
        Preview::ModeChange
    } else {
        Preview::Text
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn blob_coordinates_and_replacement_alignment() {
        let p=parse("--- a/file\n+++ b/file\n@@ -10,3 +10,4 @@\n same\n-old\n+new\n+extra\n tail\n\\ No newline at end of file\n");
        assert_eq!((p[3].old, p[3].new), (Some(10), Some(10)));
        assert_eq!((p[4].old, p[4].new), (Some(11), None));
        assert_eq!((p[6].old, p[6].new), (None, Some(12)));
        assert_eq!((p[7].old, p[7].new), (Some(12), Some(13)));
        let s = split(&p);
        assert_eq!(p[s[4].0.unwrap()].text, "-old");
        assert_eq!(p[s[4].1.unwrap()].text, "+new");
        assert!(s[5].0.is_none());
    }

    #[test]
    fn copy_uses_source_text_and_skips_empty_after_cells() {
        let lines = parse(
            "@@ -1,4 +1,3 @@\n shared\n-old1\n-old2\n+new\n tail\n\\ No newline at end of file\n",
        );
        let rows = split(&lines);
        assert_eq!(
            copy_source(&lines, None, 0..lines.len()),
            "shared\nold1\nold2\nnew\ntail"
        );
        assert_eq!(
            copy_source(&lines, Some((&rows, Side::After)), 0..rows.len()),
            "shared\nnew\ntail"
        );
    }

    #[test]
    fn split_copy_uses_the_focused_side_and_patch_copy_keeps_markers() {
        let lines = parse("@@ -1,2 +1,2 @@\n shared\n-old\n+new\n");
        let rows = split(&lines);
        // Row 2 pairs the removal with the addition.
        assert_eq!(
            copy_source(&lines, Some((&rows, Side::Before)), 2..3),
            "old"
        );
        assert_eq!(copy_source(&lines, Some((&rows, Side::After)), 2..3), "new");
        assert_eq!(copy_source(&lines, None, 0..1), "");
        assert_eq!(
            copy_patch(&lines, None, 0..lines.len()),
            "@@ -1,2 +1,2 @@\n shared\n-old\n+new"
        );
        assert_eq!(copy_patch(&lines, Some(&rows), 1..3), " shared\n-old\n+new");
    }

    #[test]
    fn selected_changes_cover_both_split_cells_and_name_their_hunk() {
        let content = prepare(parse(
            "@@ -1,2 +1,2 @@ fn a\n keep\n-old\n+new\n@@ -9 +9 @@\n-x\n+y\n",
        ));
        assert_eq!(selected_changes(&content, false, 0..3), [2]);
        // Split row 2 pairs "-old" with "+new".
        assert_eq!(selected_changes(&content, true, 2..3), [2, 3]);
        assert_eq!(hunk_of(&content, 3), Some(0));
        assert_eq!(hunk_of(&content, 5), Some(1));
        assert_eq!(
            hunk_header_parts("@@ -1,2 +1,2 @@ fn a"),
            ("-1,2 +1,2", "fn a")
        );
        assert_eq!(hunk_header_parts("@@ -9 +9 @@"), ("-9 +9", ""));
    }

    #[test]
    fn wrapping_breaks_by_columns_and_keeps_split_sides_aligned() {
        assert_eq!(wrap_ranges("abcdefg", 3), [0..3, 3..6, 6..7]);
        assert_eq!(wrap_ranges("", 3), vec![0..0]);
        // Wide characters take two columns and are never split.
        assert_eq!(wrap_ranges("日本語", 4), [0..6, 6..9]);
        assert_eq!(wrap_ranges("\tx", 4), [0..1, 1..2]);
        let content = prepare(parse(
            "@@ -1,3 +1,3 @@ a very long scope line\n keep\n-0123456789\n+short\n tail\n",
        ));
        // Rows: header ×2, keep, -long/+short, tail.
        let wrap = Wrap::split(&content, 4);
        assert_eq!(wrap.rows(), 2 + 1 + 3 + 1);
        assert_eq!(wrap.first(2), 3);
        assert_eq!(wrap.first(3), 6);
        assert_eq!(wrap.locate(5), (2, 2));
        assert_eq!(wrap.locate(6), (3, 0));
        let (prefix, text) = shown_text(&content.lines[2]);
        assert_eq!((prefix, text), (1, "0123456789"));
    }

    #[test]
    fn later_hunks_get_a_gap_row_above_their_header() {
        let content = prepare(parse("@@ -1 +1 @@\n-a\n+b\n@@ -9 +9 @@\n x\n"));
        let wrap = Wrap::unified(&content);
        // header ×2, -a, +b, gap, header ×2, x
        assert_eq!(wrap.rows(), 8);
        assert_eq!(wrap.locate(1), (0, 1));
        assert_eq!(wrap.first(3), 4);
        assert_eq!(wrap.locate(6), (3, 2));
        assert_eq!(wrap.locate(7), (4, 0));
        let gaps: Vec<_> = (0..8)
            .filter(|&v| wrap.is_gap(v, &content.hunk_rows))
            .collect();
        assert_eq!(gaps, [4]);

        // header ×2, -a/+b, gap, header ×2, x
        let split = Wrap::split(&content, 80);
        assert_eq!(split.rows(), 7);
        assert_eq!(split.locate(5), (2, 2));
        assert!(split.is_gap(3, &content.split_hunk_rows));
    }

    #[test]
    fn selection_follows_its_rows_or_is_dropped() {
        let old = ["a", "b", "c", "d"];
        let new = ["x", "a", "b", "c", "d"];
        assert_eq!(reanchor(&old, &new, 1..3), Some(2..4));
        assert_eq!(reanchor(&old, &["a", "z", "d"], 1..3), None);
        assert_eq!(
            reanchor(&["b", "x", "b"], &["b", "y", "y", "b"], 2..3),
            Some(3..4)
        );
        assert_eq!(reanchor(&old, &new, 3..3), None);
    }

    #[test]
    fn hunk_position_follows_the_viewport_and_the_arrows() {
        let rows = [0, 10, 20];
        let at = |top, end, cursor| hunk_position(&rows, top, top + 8, end, cursor).unwrap();
        let position = |current, previous, next| HunkPosition {
            current,
            previous,
            next,
        };
        assert_eq!(at(0, false, None), position(0, None, Some(1)));
        assert_eq!(at(14, false, None), position(1, Some(1), Some(2)));
        assert_eq!(at(10, false, None), position(1, Some(0), Some(2)));
        assert_eq!(at(15, true, None), position(2, Some(1), None));
        assert_eq!(at(25, true, None), position(2, Some(2), None));
        assert_eq!(at(15, true, Some(1)), position(2, Some(1), None));
        assert_eq!(at(14, true, Some(2)), position(2, Some(1), None));
        let all = |cursor| hunk_position(&rows, 0, 30, true, cursor).unwrap();
        assert_eq!(all(None), position(2, Some(1), None));
        assert_eq!(all(Some(1)), position(1, Some(0), Some(2)));
        assert_eq!(all(Some(0)), position(0, None, Some(1)));
        assert!(hunk_position(&[], 0, 0, false, None).is_none());
    }

    #[test]
    fn match_ranges_ignore_case() {
        assert_eq!(match_ranges("Foo foo FOO", " foo "), [0..3, 4..7, 8..11]);
        assert!(match_ranges("text", "  ").is_empty());
    }

    #[test]
    fn find_searches_source_text_without_markers() {
        let lines = parse("@@ -1,2 +1,2 @@ fn main\n keep\n-Old value\n+new VALUE\n");
        assert_eq!(find_rows(&lines, None, "value"), [2, 3]);
        assert!(find_rows(&lines, None, "+new").is_empty());
        assert_eq!(find_rows(&lines, None, "main"), [0]);
        let rows = split(&lines);
        assert_eq!(find_rows(&lines, Some(&rows), "value"), [2]);
        assert!(find_rows(&lines, None, "  ").is_empty());
    }

    #[test]
    fn classifies_comparisons_without_text_hunks() {
        assert_eq!(classify("@@ -1 +1 @@\n-a\n+b\n", true), Preview::Text);
        assert_eq!(classify("@@ -1 +1 @@\n", false), Preview::Oversized);
        assert_eq!(classify("", true), Preview::NoChanges);
        let cases = [
            ("Binary files a/x and b/x differ\n", Preview::Binary),
            (
                "similarity index 100%\nrename from a\nrename to b\n",
                Preview::Renamed,
            ),
            (
                "new file mode 100644\nindex 0000000..e69de29\n",
                Preview::EmptyAdded,
            ),
            ("deleted file mode 100644\n", Preview::EmptyDeleted),
            ("old mode 100644\nnew mode 100755\n", Preview::ModeChange),
        ];
        for (patch, expected) in cases {
            assert_eq!(
                classify(&format!("diff --git a/x b/x\n{patch}"), true),
                expected
            );
        }
        assert!(!Preview::Binary.has_layout());
    }
}
