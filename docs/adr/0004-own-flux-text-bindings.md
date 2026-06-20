# ADR-0004: wisp owns the flux-text Rust bindings

- Status: Superseded by [ADR-0007](0007-split-flux-stack.md) — flux-text was
  merged into `libflux` as the `flux::text` module for flux v0.1, so there is
  no longer a separate library or `-sys` crate to own. The body below is
  preserved verbatim as historical record.
- Date: 2026-06-16

## Context

flux-core ships Rust bindings, but `flux-text` — the shaping, layout, and
glyph-run engine wisp needs for text — did not. wisp must shape and draw
real text and map screen positions to byte offsets for the caret.

## Decision

Create the flux-text Rust bindings in the flux repository, mirroring
flux-core's layout: a `flux-text-sys` crate (bindgen over `<flux/text.h>`)
and a safe `flux-text` crate. The safe crate accepts flux-core's `Device`,
`Canvas`, and `Arena` handles and casts their raw pointers to the
ABI-identical types `flux-text-sys` declares. wisp's `wisp-render` wraps this
as a `TextEngine`.

## Alternatives

- Keep a private `-sys` crate inside wisp. Faster locally, but the binding is
  generally useful and belongs with flux, next to flux-core's bindings.
- Render text without flux-text (own shaping). Duplicates a hard, solved
  problem (BiDi, kerning, atlas management) that flux-text already handles.

## Consequences

- The binding build resolves both flux-core and flux-text uninstalled
  pkg-config files; wisp wires `FLUX_BUILD_DIR` and `FLUX_TEXT_BUILD_DIR`.
- New safe wrappers (for example flux-core's `Arena`) are added to flux's
  binding crates on demand.
- Soft-wrapping is deferred until flux-text grows a wrapping layer; wisp draws
  source lines as written for now.

## See Also

- [The flux Stack](../explanation/flux-stack.md)
- [How to Add a flux Binding](../how-to/add-a-flux-binding.md)
