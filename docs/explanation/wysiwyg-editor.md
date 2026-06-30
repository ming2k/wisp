# The WYSIWYG Editor

wisp is WYSIWYG in the Typora sense: there is no split editor/preview. The
Markdown source and its rendered form are the same surface. This page explains
why that forces wisp to carry its own render path instead of painting through
some external Markdown renderer, what the editor's layout actually does, and
where the boundary falls.

For the decision that the caret's line shows raw Markdown, see
[ADR-0003](../adr/0003-active-line-reveals-markup.md). For the per-frame
paint mechanics, see [Rendering Pipeline](rendering-pipeline.md).

## Why the editor carries its own render path

The flux stack wisp builds on (see [The flux Stack](flux-stack.md)) is a
rendering engine + UI engine: flux draws pixels and shapes text, lens draws
widgets. Neither renders Markdown. A Typora-style editing surface needs five
things a plain draw API cannot provide on its own:

| Requirement | What the editor needs |
|-------------|-----------------------|
| **Caret mapping (both directions)** | `byte offset → pixel` (to draw the bar) and `pixel → byte` (for click hit-testing). The caret is a byte offset in the source. |
| **Selection highlighting** | Paint an arbitrary byte range `[lo, hi)` across wrapped lines. |
| **Raw source on the caret line** | While the caret is on `## Heading`, show the literal `##` so it can be edited; hide it again once the caret leaves. For inline markup, only the element next to the caret (e.g. the `**` of the bold run the cursor is in) shows; other bold/code/link runs on the same line stay styled. This is the core of WYSIWYG. |
| **IME pre-edit** | Draw the composition string with an underline at the caret. |
| **Caret-aware deferred rendering** | Do not snap a code block into its rendered form until the user moves the caret off the opening fence (see below). |

These are editing concerns, not rendering-engine concerns, so they live in
the editor itself. `wisp-app::page` therefore builds its own line-based layout
over `flux::text` and the flux canvas.

## How the line-based layout works

`paint_note` walks the note body line by line, tracking each line's byte
offset, and styles each line by its Markdown role (heading, paragraph,
bullet, fenced code, blockquote, table, or standalone image). Two rules
make the Typora model exact and cheap at the line level:

- **Caret placement.** The caret is a byte offset. The painter finds the line
  it falls on and measures the prefix of that line to position the insertion
  bar.
- **Per-line block markers, per-element inline markup.** The line containing
  the caret renders its *block-level* prefix (`#`, `-`, `>`, `[ ]`) as raw
  source so the marker is editable; every other line renders a glyph or bar
  in its place. Inline markup (`**bold**`, `` `code` ``, `[[wikilink]]`)
  reveals at a finer granularity: only the element the caret is adjacent to
  (within one source byte) draws its markers, regardless of whether it sits
  in a paragraph, a bullet, a quote, or a heading. The two rules share one
  renderer, so a `**bold**` span behaves the same in every container. Source
  mode (`Ctrl+/`) forces every marker visible on every line.

Clicks go through `hit_test_note`, which mirrors the painter's layout exactly
— same line heights, same gaps, same indent — so a click on a pixel maps back
to the source byte the user meant. The two functions must stay in lockstep:
any layout change in `paint_note` has a matching change in `hit_test_note`.

### Code blocks: rendering vs. editing

Fenced code blocks show the split between rendering and editing clearly:

- **Rendering concern — continuous background.** The painter draws a rounded
  background per content line, but with a bar height that bridges the line
  gap so consecutive bars tile into a single uninterrupted surface — the same
  visual goal any read-only Markdown renderer would have, achieved line by
  line because the editor paints line by line.
- **Editing concern — deferred rendering.** While the caret sits on the
  opening ` ```lang ` fence, the block is "uncommitted": the painter renders
  the whole block as raw source (no background, no syntax highlighting, no
  muted code style) so the user can type or fix the language hint without the
  rendering snapping in mid-keystroke. Once the caret leaves the fence —
  typically by pressing Enter — the block becomes active and renders
  normally. This is purely caret-aware behaviour; a read-only renderer has no
  caret and cannot express it.

## A note on the former `flux-md`

Earlier revisions of the flux stack shipped a separate `flux-md` library — a
read-only Markdown renderer. It was removed for v0.1: Markdown rendering is a
format concern, not a rendering-engine concern, and consumers (wisp included)
parse their own format and draw through flux + lens. The historical comparison
between the editor's per-line painter and `flux-md`'s block-level one is
preserved in [ADR-0001](../adr/0001-flux-graphics-stack.md). Should a future
dedicated Markdown renderer land (in wisp or as a separate crate), the editor
would still own caret mapping, selection, and the caret-line reveal — those
parts of the layout are irreducibly editing concerns.

## See Also

- [ADR-0003: The caret's line reveals raw Markdown](../adr/0003-active-line-reveals-markup.md)
- [Rendering Pipeline](rendering-pipeline.md)
- [The flux Stack](flux-stack.md)
- [Architecture](architecture.md)
