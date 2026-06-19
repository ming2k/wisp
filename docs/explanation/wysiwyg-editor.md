# The WYSIWYG Editor

wisp is WYSIWYG in the Typora sense: there is no split editor/preview. The
Markdown source and its rendered form are the same surface. This page explains
why that forces wisp to carry its own render path instead of delegating to
**flux-md** (the sibling read-only Markdown renderer), what the editor's
layout actually does, and where the boundary between the two projects falls.

For the decision that the caret's line shows raw Markdown, see
[ADR-0003](../adr/0003-active-line-reveals-markup.md). For the per-frame
paint mechanics, see [Rendering Pipeline](rendering-pipeline.md).

## Why wisp cannot render the editor through flux-md

flux-md (`flux_md_draw`) is a read-only renderer: it parses a Markdown
document with md4c and paints the finished, styled form onto a canvas. It
already renders fenced code blocks correctly — one continuous rounded
background per block, computed from the total line count. But an editable
Typora-style surface needs five things a read-only `draw → height` API
cannot provide:

| Requirement | What the editor needs | What flux-md offers |
|-------------|-----------------------|---------------------|
| **Caret mapping (both directions)** | `byte offset → pixel` (to draw the bar) and `pixel → byte` (for click hit-testing). The caret is a byte offset in the source. | Returns total height only; no per-line layout introspection. |
| **Selection highlighting** | Paint an arbitrary byte range `[lo, hi)` across wrapped lines. | No selection API. |
| **Raw source on the caret line** | While the caret is on `## Heading`, show the literal `##` so it can be edited; hide it again once the caret leaves. This is the core of WYSIWYG. | Emits the final styled form only; no "raw mode". |
| **IME pre-edit** | Draw the composition string with an underline at the caret. | No concept of a caret or composition. |
| **Caret-aware deferred rendering** | Do not snap a code block into its rendered form until the user moves the caret off the opening fence (see below). | Read-only; no caret to be aware of. |

Because these are editing concerns, not rendering concerns, they can only
live in the editor. So `wisp-app::page` builds its own line-based layout over
flux-text and the flux canvas, and flux-md is — for now — unused at runtime
even though it is a declared dependency. It remains valuable as a styling
reference and a future export path.

## How the line-based layout works

`paint_note` walks the note body line by line, tracking each line's byte
offset, and styles each line by its Markdown role (heading, paragraph,
bullet, fenced code, blockquote, table, or standalone image). Two properties
make the Typora model exact and cheap at the line level:

- **Caret placement.** The caret is a byte offset. The painter finds the line
  it falls on and measures the prefix of that line to position the insertion
  bar.
- **Active-line markup.** The line containing the caret renders as raw source
  so its Markdown markers are visible and editable (`reveal_markers` in the
  code); every other line renders with markers hidden and styling applied.

Clicks go through `hit_test_note`, which mirrors the painter's layout exactly
— same line heights, same gaps, same indent — so a click on a pixel maps back
to the source byte the user meant. The two functions must stay in lockstep:
any layout change in `paint_note` has a matching change in `hit_test_note`.

### Code blocks: a concrete example of the boundary

Fenced code blocks show the split between rendering and editing clearly:

- **Rendering concern — continuous background.** flux-md's `flush_code`
  computes the block's total height and draws one rounded rectangle behind
  every line. wisp's painter draws the background per content line, but with
  a bar height that bridges the line gap so consecutive bars tile into a
  single uninterrupted surface. The *visual goal* is the same; only the
  *mechanism* differs because the editor paints line by line.
- **Editing concern — deferred rendering.** While the caret sits on the
  opening ` ```lang ` fence, the block is "uncommitted": the painter renders
  the whole block as raw source (no background, no syntax highlighting, no
  muted code style) so the user can type or fix the language hint without the
  rendering snapping in mid-keystroke. Once the caret leaves the fence —
  typically by pressing Enter — the block becomes active and renders
  normally. This is purely caret-aware behaviour; a read-only renderer like
  flux-md has no caret and cannot express it.

## The architectural trade-off

Because the editor reimplements what flux-md already does (block backgrounds,
list markers, heading sizes), any visual bug in the editor's path is a bug
flux-md may already have fixed. The continuous-background bug was exactly
that: flux-md drew a single bar correctly, while wisp's per-line bars left
seams between lines.

The boundary today is:

- **flux-md** owns the *rendering* of finished Markdown. It is the canonical
  reference for how a block should look.
- **wisp's page painter** owns the *editing layout*: caret mapping,
  selection, raw-on-caret-line, IME, and caret-aware behaviours like deferred
  code-block rendering. It borrows flux-md's visual conventions but
  re-derives them line by line.

Closing the gap is a future investment, not a quick fix: flux-md's API would
need to expose per-line layout, caret mapping, and per-line render overrides
before the editor could consume it directly. Until then, the two paths
duplicate the rendering rules, and the page painter is where editing-driven
visual bugs get fixed.

## See Also

- [ADR-0003: The caret's line reveals raw Markdown](../adr/0003-active-line-reveals-markup.md)
- [Rendering Pipeline](rendering-pipeline.md)
- [The flux Stack](flux-stack.md)
- [Architecture](architecture.md)
