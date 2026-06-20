# ADR-0001: Render through the flux graphics stack

- Status: Accepted
- Date: 2026-06-16
- Amended: 2026-06-20 by [ADR-0007](0007-split-flux-stack.md) for the
  flux/loom/weave repo split. The decision below — render entirely through
  flux — stands; only the *composition* of the stack changed (see ADR-0007).

## Context

wisp needs to draw styled text, shapes, and images at interactive rates,
both in a window and headlessly for testing. flux is a sibling, actively
developed C23 graphics library: a Vulkan-first 2D canvas plus text shaping
in one library since v0.1. (At the time this ADR was written, flux was a
monorepo of `flux-core`, `flux-text`, `flux-md`, and `flux-ui`; see
[ADR-0007](0007-split-flux-stack.md) for the split.)

## Decision

wisp renders entirely through the flux stack. `wisp-render` wraps flux's
canvas and text engines; `wisp-app` drives a flux surface — offscreen for
headless rendering, or a swapchain on a `VkSurfaceKHR` for the window.

## Alternatives

- A pure-Rust GPU stack (`wgpu` + `cosmic-text` + a vector renderer). Capable,
  but flux is the project's own actively developed stack and the stated
  foundation for this product; using it keeps one rendering codebase and feeds
  improvements back into flux.
- An immediate-mode GUI toolkit (`egui`). Fast to start, but its text and
  layout model does not fit a Typora-style document surface, and it would not
  exercise flux.

## Consequences

- wisp depends on built sibling `flux` and `loom` checkouts; the binding
  build is wired through `FLUX_BUILD_DIR` and `LOOM_BUILD_DIR`
  (see [Setup](../dev/setup.md)).
- Missing safe wrappers are added to flux's binding crates on demand.
- The offscreen surface enables deterministic, windowless visual checks; see
  [Rendering Pipeline](../explanation/rendering-pipeline.md).

## See Also

- [The flux Stack](../explanation/flux-stack.md)
- [Architecture](../explanation/architecture.md)
