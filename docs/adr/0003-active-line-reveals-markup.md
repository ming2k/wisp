# ADR-0003: The caret's line reveals raw Markdown

- Status: Accepted
- Date: 2026-06-16

## Context

wisp is WYSIWYG in the Typora sense: there is no split editor/preview. The
Markdown source and its rendered form are the same surface. This creates two
competing needs: rendered lines should hide their markers (`**`, `` ` ``,
`# `, `![](...)`), but the caret must map exactly to a byte offset in the
source, and the user must be able to edit the markers.

## Decision

The line containing the caret renders as raw source — markers visible — so
caret placement and editing are exact. Every other line renders styled with
markers hidden: bold and inline code apply, headings size up, and a
standalone `![alt](src)` becomes the image. Markup reveals only where you are
editing.

## Alternatives

- Always hide markers and map the caret through the rendered text. Requires a
  bidirectional source↔display offset mapping per inline span; fragile while
  typing partial markup.
- Always show markers (a plain source editor). Simple and exact, but not
  WYSIWYG.

## Consequences

- Caret-line rendering and non-caret rendering diverge by design in the page
  painter.
- Inline parsing tolerates unmatched markers (treated as literal), so a
  half-typed `**` never corrupts a line.
- The page painter stays line-based, which keeps exact caret mapping cheap;
  see [Rendering Pipeline](../explanation/rendering-pipeline.md).

## See Also

- [Rendering Pipeline](../explanation/rendering-pipeline.md)
