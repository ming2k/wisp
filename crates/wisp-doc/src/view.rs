//! The page view: a flat, laid-out projection of a [`Doc`] for linear
//! rendering (ADR-0009 M2).
//!
//! `page_view` walks the root's children in order and produces a
//! [`PageView`] — a flat list of [`PageBlock`]s carrying each block's
//! [`ObjId`], kind, and content. This is the consumption target for the
//! renderer: where `wisp-app::page::paint_note` today re-parses the note
//! body line-by-line with its own scanners, it will instead call
//! `page_view(&doc)` and walk the resulting blocks. The renderer's
//! duplicate parse path (the `scan_*` / `classify` machinery) goes away.
//!
//! ## Why a flat projection, not the Doc itself
//!
//! The Doc is a flat `HashMap<ObjId, Obj>` — efficient for edits and
//! lookups by id, but the renderer needs an *ordered* sequence of blocks
//! to draw top-to-bottom. `PageView` is that sequence, pre-walked and
//! ready to iterate. It also carries each block's `ObjId` so hit-testing
//! and selection map back to the IR (not to byte offsets in a source
//! string).
//!
//! ## Scope
//!
//! M2-minimal: blocks carry their id, kind, and content (spans for text
//! blocks, body for code, alt/src for images). Source byte ranges
//! (needed to map between the old byte-offset caret model and the new
//! object-space model during the transition) land alongside the renderer
//! migration, not here — this module defines the stable consumption
//! shape, not the transition glue.

use crate::{Doc, ObjData, ObjId, Span};

/// A laid-out document for linear (page-style) rendering. The blocks are
/// in document order; each carries its source [`ObjId`] so the renderer's
/// hit-testing and selection can address the IR directly.
#[derive(Debug, Clone)]
pub struct PageView {
    pub blocks: Vec<PageBlock>,
}

/// One block in the linear page flow. Variants mirror [`ObjData`] minus
/// the `Page` root (which never appears as a renderable block).
#[derive(Debug, Clone)]
pub enum PageBlock {
    Heading {
        id: ObjId,
        level: u8,
        spans: Vec<Span>,
    },
    Paragraph {
        id: ObjId,
        spans: Vec<Span>,
    },
    Bullet {
        id: ObjId,
        spans: Vec<Span>,
    },
    Code {
        id: ObjId,
        lang: Option<String>,
        body: String,
    },
    Image {
        id: ObjId,
        alt: String,
        src: String,
    },
    /// A blockquote line. Rendered with a quote bar; content in `spans`.
    Blockquote {
        id: ObjId,
        spans: Vec<Span>,
    },
    /// A GFM task-list item. Rendered like a bullet with a checkbox glyph.
    TaskItem {
        id: ObjId,
        spans: Vec<Span>,
        checked: bool,
    },
    /// A GFM pipe table. `aligns`, `header`, `rows` mirror the IR payload.
    Table {
        id: ObjId,
        aligns: Vec<crate::Align>,
        header: Vec<Vec<Span>>,
        rows: Vec<Vec<Vec<Span>>>,
    },
    /// A thematic break (horizontal rule). No content.
    ThematicBreak {
        id: ObjId,
    },
}

impl PageBlock {
    /// The source object's id — the renderer's handle back into the IR
    /// for hit-testing, selection, and (eventually) inline editing.
    pub fn id(&self) -> ObjId {
        match self {
            PageBlock::Heading { id, .. }
            | PageBlock::Paragraph { id, .. }
            | PageBlock::Bullet { id, .. }
            | PageBlock::Code { id, .. }
            | PageBlock::Image { id, .. }
            | PageBlock::Blockquote { id, .. }
            | PageBlock::TaskItem { id, .. }
            | PageBlock::Table { id, .. }
            | PageBlock::ThematicBreak { id } => *id,
        }
    }
}

/// Project a [`Doc`] into a flat, ordered [`PageView`] by walking the
/// root's children. Non-renderable kinds (the root `Page` itself, future
/// kinds the view does not know) are skipped.
pub fn page_view(doc: &Doc) -> PageView {
    let mut blocks = Vec::new();
    for &id in doc.children(doc.root()) {
        let obj = doc.get(id);
        match obj.data.clone() {
            ObjData::Heading { level, spans } => {
                blocks.push(PageBlock::Heading { id, level, spans })
            }
            ObjData::Paragraph { spans } => blocks.push(PageBlock::Paragraph { id, spans }),
            ObjData::Bullet { spans } => blocks.push(PageBlock::Bullet { id, spans }),
            ObjData::Code { lang, body } => blocks.push(PageBlock::Code { id, lang, body }),
            ObjData::Image { alt, src } => blocks.push(PageBlock::Image { id, alt, src }),
            ObjData::Blockquote { spans } => blocks.push(PageBlock::Blockquote { id, spans }),
            ObjData::TaskItem { spans, checked } => {
                blocks.push(PageBlock::TaskItem { id, spans, checked })
            }
            ObjData::Table {
                aligns,
                header,
                rows,
            } => blocks.push(PageBlock::Table {
                id,
                aligns,
                header,
                rows,
            }),
            ObjData::ThematicBreak => blocks.push(PageBlock::ThematicBreak { id }),
            ObjData::Page { .. } => {}
        }
    }
    PageView { blocks }
}

// ---- Tests ---------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Obj;

    #[test]
    fn page_view_walks_children_in_order() {
        let mut doc = Doc::new();
        let h = doc.push_child(doc.root(), Obj::heading(1, vec![Span::plain("Title")]));
        let p = doc.push_child(doc.root(), Obj::paragraph(vec![Span::plain("Body")]));
        let c = doc.push_child(doc.root(), Obj::code(None, "let x = 5;".into()));

        let view = page_view(&doc);
        assert_eq!(view.blocks.len(), 3);
        assert_eq!(view.blocks[0].id(), h);
        assert_eq!(view.blocks[1].id(), p);
        assert_eq!(view.blocks[2].id(), c);
    }

    #[test]
    fn page_view_preserves_kinds_and_content() {
        let mut doc = Doc::new();
        doc.push_child(doc.root(), Obj::heading(2, vec![Span::plain("Section")]));
        doc.push_child(doc.root(), Obj::paragraph(vec![Span::plain("Text")]));
        doc.push_child(doc.root(), Obj::bullet(vec![Span::plain("Item")]));
        doc.push_child(
            doc.root(),
            Obj::code(Some("rust".into()), "fn main() {}".into()),
        );
        doc.push_child(doc.root(), Obj::image("alt".into(), "pic.png".into()));

        let view = page_view(&doc);
        match &view.blocks[0] {
            PageBlock::Heading { level, spans, .. } => {
                assert_eq!(*level, 2);
                assert_eq!(spans[0].text, "Section");
            }
            other => panic!("expected Heading, got {other:?}"),
        }
        match &view.blocks[3] {
            PageBlock::Code { lang, body, .. } => {
                assert_eq!(lang.as_deref(), Some("rust"));
                assert_eq!(body, "fn main() {}");
            }
            other => panic!("expected Code, got {other:?}"),
        }
        match &view.blocks[4] {
            PageBlock::Image { alt, src, .. } => {
                assert_eq!(alt, "alt");
                assert_eq!(src, "pic.png");
            }
            other => panic!("expected Image, got {other:?}"),
        }
    }

    #[test]
    fn page_view_carries_marks_on_spans() {
        use crate::{Mark, MarkSet};
        let mut marks = MarkSet::empty();
        marks.push(Mark::Bold);
        let mut doc = Doc::new();
        doc.push_child(
            doc.root(),
            Obj::paragraph(vec![
                Span::plain("a "),
                Span {
                    text: "bold".into(),
                    marks,
                },
            ]),
        );
        let view = page_view(&doc);
        match &view.blocks[0] {
            PageBlock::Paragraph { spans, .. } => {
                assert!(spans[1].marks.is_bold(), "marks survive into the page view");
            }
            other => panic!("expected Paragraph, got {other:?}"),
        }
    }

    #[test]
    fn page_view_empty_doc_yields_no_blocks() {
        let view = page_view(&Doc::new());
        assert!(view.blocks.is_empty());
    }

    #[test]
    fn page_view_projects_blockquote_and_thematic_break() {
        let mut doc = Doc::new();
        let bq = doc.push_child(doc.root(), Obj::blockquote(vec![Span::plain("q")]));
        let hr = doc.push_child(doc.root(), Obj::thematic_break());

        let view = page_view(&doc);
        assert_eq!(view.blocks.len(), 2);
        assert_eq!(view.blocks[0].id(), bq);
        assert_eq!(view.blocks[1].id(), hr);
        match &view.blocks[0] {
            PageBlock::Blockquote { spans, .. } => assert_eq!(spans[0].text, "q"),
            other => panic!("expected Blockquote, got {other:?}"),
        }
        assert!(matches!(view.blocks[1], PageBlock::ThematicBreak { .. }));
    }

    #[test]
    fn page_view_projects_task_item_with_checked_state() {
        let mut doc = Doc::new();
        let t0 = doc.push_child(doc.root(), Obj::task_item(vec![Span::plain("a")], false));
        let _t1 = doc.push_child(doc.root(), Obj::task_item(vec![Span::plain("b")], true));

        let view = page_view(&doc);
        assert_eq!(view.blocks.len(), 2);
        match &view.blocks[0] {
            PageBlock::TaskItem { id, spans, checked } => {
                assert_eq!(*id, t0);
                assert!(!checked);
                assert_eq!(spans[0].text, "a");
            }
            other => panic!("expected TaskItem, got {other:?}"),
        }
        match &view.blocks[1] {
            PageBlock::TaskItem { checked, .. } => assert!(*checked),
            other => panic!("expected TaskItem, got {other:?}"),
        }
    }

    #[test]
    fn page_view_block_ids_match_doc_obj_ids() {
        // The renderer will use PageBlock::id() to address the IR for
        // hit-testing and selection. This test pins the contract that
        // the id in the view IS the id in the Doc.
        let mut doc = Doc::new();
        let id = doc.push_child(doc.root(), Obj::paragraph(vec![Span::plain("hi")]));
        let view = page_view(&doc);
        assert_eq!(view.blocks[0].id(), id);
        assert!(doc.objects.contains_key(&view.blocks[0].id()));
    }
}
