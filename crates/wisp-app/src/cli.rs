//! Command-line parsing for wisp.
//!
//! Hand-rolled rather than pulling in `clap` — the surface is small (a few
//! subcommands with one optional positional each) and the binary already
//! links a heavy GPU stack, so a zero-dep parser keeps startup fast. The
//! usage text is the single source of truth: [`USAGE`] is printed for
//! `--help`, `-h`, unknown arguments, and parsing failures.
//!
//! Exit codes follow the BSD `sysexits.h` convention where it lines up:
//!   - `0`  success (including `--help`)
//!   - `1`  runtime failure (render error, GPU init failure, I/O error)
//!   - `2`  usage error (unknown argument, missing required value)

use std::path::PathBuf;

/// The complete CLI usage text. Used for `--help`, `-h`, and error messages
/// so they can never drift apart.
pub const USAGE: &str = "\
wisp — a WYSIWYG Markdown note-taking app.

USAGE:
    wisp                             Open the editor window.
    wisp --png [PATH]                Headless: render a sample note to a PNG.
    wisp --png-media [PATH]          Headless: render a note with an embedded image.
    wisp --png-chrome [PATH]         Headless: render the chrome alone.
    wisp --png-sel [PATH]            Headless: render a sample with a selection.
    wisp --export <md|html|pdf> [P]  Export the most recent note (or sample).
    wisp --help, -h                  Show this message.

ENV:
    RUST_LOG=wisp=info               Logging verbosity (debug/info/warn/error).

The default PATH for headless renders is under scratch/. Notes live under
$XDG_DATA_HOME/wisp (or ~/.local/share/wisp).
";

/// A parsed command-line.
pub enum Command {
    /// Run the windowed app.
    Run,
    /// `--png [PATH]` — render the bundled sample note.
    PngSample(PathBuf),
    /// `--png-media [PATH]` — render a sample with an embedded image.
    PngMedia(PathBuf),
    /// `--png-chrome [PATH]` — render only the chrome (sidebar/settings).
    PngChrome(PathBuf),
    /// `--png-sel [PATH]` — render the sample with a fixed selection.
    PngSelection(PathBuf),
    /// `--export <fmt> [PATH]` — export the most recent note.
    Export { fmt: String, out: PathBuf },
}

/// Parse `std::env::args`. On a usage error, prints the message + [`USAGE`]
/// to stderr and exits with code 2. On `--help`/`-h`, prints to stdout and
/// exits 0 — so the returned [`Command`] never includes a "Help" variant.
pub fn parse() -> Command {
    let mut args = std::env::args().skip(1);
    let Some(first) = args.next() else {
        return Command::Run;
    };
    match first.as_str() {
        "--help" | "-h" => {
            print!("{USAGE}");
            std::process::exit(0);
        }
        "--png" => Command::PngSample(out_path(args.next(), "scratch/wisp-note.png")),
        "--png-media" => Command::PngMedia(out_path(args.next(), "scratch/wisp-media.png")),
        "--png-chrome" => Command::PngChrome(out_path(args.next(), "scratch/wisp-chrome.png")),
        "--png-sel" => Command::PngSelection(out_path(args.next(), "scratch/wisp-sel.png")),
        "--export" => {
            let fmt = match args.next() {
                Some(s) => s,
                None => usage_error("--export needs a format (md|html|pdf)"),
            };
            let default = format!("wisp-note.{}", fmt_alias_ext(&fmt));
            Command::Export {
                fmt,
                out: out_path(args.next(), &default),
            }
        }
        other => usage_error(&format!("unknown argument {other:?}")),
    }
}

/// Resolve an optional output path argument, falling back to `default`.
fn out_path(arg: Option<String>, default: &str) -> PathBuf {
    arg.map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(default))
}

/// Best-effieve extension alias for the export default path, so
/// `wisp --export html` lands at `wisp-note.html` not `wisp-note.html`.
fn fmt_alias_ext(fmt: &str) -> &str {
    match fmt {
        "md" => "md",
        "html" | "htm" => "html",
        "pdf" => "pdf",
        _ => "txt",
    }
}

/// Print `msg` + [`USAGE`] to stderr and exit with code 2.
fn usage_error(msg: &str) -> ! {
    eprintln!("wisp: {msg}\n");
    eprintln!("{USAGE}");
    std::process::exit(2);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fmt_alias_ext_covers_common_cases() {
        assert_eq!(fmt_alias_ext("md"), "md");
        assert_eq!(fmt_alias_ext("html"), "html");
        assert_eq!(fmt_alias_ext("htm"), "html");
        assert_eq!(fmt_alias_ext("pdf"), "pdf");
        assert_eq!(fmt_alias_ext("bogus"), "txt");
    }
}
