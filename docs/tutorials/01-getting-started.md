# Getting Started

In this tutorial you will build wisp, render a note to an image without
opening a window, and then open the editor. By the end you will have a working
development build and will have seen wisp draw a note two different ways.

You need a Linux machine with the toolchain from [Setup](../dev/setup.md) and
`flux` and `loom` checkouts beside your wisp checkout.

## 1. Build flux and loom

wisp links the C libraries from the sibling `flux` and `loom` checkouts, so
build them first. From your wisp checkout:

```bash
# flux: device + 2D canvas + text shaping, one library
cd ../flux
meson setup build -Dshaping=fthb
meson compile -C build

# loom: the immediate-mode UI engine for the chrome
cd ../loom
meson setup build
meson compile -C build
```

When this finishes you will have `libflux.so` and `libloom.so` in their
`build/` directories. wisp is already configured to find them.

## 2. Build wisp

Back in the wisp checkout root:

```bash
cargo build
```

The first build compiles the flux + loom bindings and the three wisp crates.
It finishes with `Finished` and no errors.

## 3. Render a note to an image

You do not need a window to see wisp draw. Render the built-in sample note to
a PNG:

```bash
cargo run -p wisp-app -- --png scratch/getting-started.png
```

Open `scratch/getting-started.png`. You will see a rendered note: a large
heading, body text, a styled code block, and a blue caret. This is the same
drawing code the window uses.

## 4. Embed an image

Now render a note that contains a picture:

```bash
cargo run -p wisp-app -- --png-media scratch/with-image.png
```

Open `scratch/with-image.png`. The note now shows an inline image between
paragraphs. Behind the scenes wisp stored the image content-addressed in a
note store under `scratch/store/` and referenced it with Markdown.

## 5. Open the editor

If you are on a system with a Vulkan device and a Linux desktop (Wayland or
open the window:

```bash
cargo run -p wisp-app
```

A window titled "wisp" opens to the most recent note, or to a blank note if
the store is empty. Type to insert text, use the
arrow keys to move the caret, and scroll with the mouse wheel. Notice that the
line you are editing shows its raw Markdown markers while the others render
styled. Press `Ctrl+S` to save the current note. Close the window to exit.

## What you learned

You built flux and wisp, rendered notes headlessly to PNGs, and ran the live
editor. To go deeper:

- [How-to guides](../how-to/index.md) for specific tasks.
- [Rendering Pipeline](../explanation/rendering-pipeline.md) for how a note
  becomes pixels.
- [Testing](../dev/testing.md) to run and extend the test suite.
