//! Fills the gaps in tables that senders take apart.
//!
//! Mail made for phones often gives cells `display:block`, and some senders
//! build tables out of divs without rows. CSS says a browser then adds the
//! missing table, row or cell around such content. Blitz doesn't yet: it leaves
//! out whatever isn't a proper part of the table, and the mail looks empty. So
//! the missing boxes are added to the document here.

use blitz_dom::{BaseDocument, CopyStyleGetters, NodeId, QualName, local_name, ns};
use style::values::specified::box_::{DisplayInside, DisplayOutside};

/// Children that need boxes around them, outermost box first.
struct Gap {
    children: Vec<NodeId>,
    boxes: &'static [&'static str],
}

#[derive(Clone, Copy, PartialEq)]
enum Part {
    Group,
    Row,
    Cell,
    /// Columns, captions and anything else that is never laid out in the grid.
    Other,
    Content,
}

/// Adds the missing boxes and returns them, for `remove`. Styles must be
/// resolved before, and again after if there were any.
pub fn fill(doc: &mut BaseDocument) -> Vec<NodeId> {
    let mut gaps = Vec::new();
    find(doc, doc.root_element().id, &mut gaps);
    let mut added = Vec::new();
    if gaps.is_empty() {
        return added;
    }
    let mut m = doc.mutate();
    for gap in gaps {
        let mut inner = None;
        for display in gap.boxes {
            let new = m.create_element(QualName::new(None, ns!(html), local_name!("div")), vec![]);
            m.set_style_property(new, "display", display);
            match inner {
                None => m.insert_nodes_before(gap.children[0], &[new]),
                Some(outer) => m.append_children(outer, &[new]),
            }
            inner = Some(new);
            added.push(new);
        }
        if let Some(inner) = inner {
            m.append_children(inner, &gap.children);
        }
    }
    drop(m);
    forget_layout(doc);
    added
}

/// Puts everything back where the sender had it.
pub fn remove(doc: &mut BaseDocument, added: Vec<NodeId>) {
    let mut m = doc.mutate();
    // Innermost first, so that each box is empty when it goes.
    for id in added.into_iter().rev() {
        let children = m.child_ids(id);
        if !children.is_empty() {
            m.insert_nodes_before(id, &children);
        }
        m.remove_and_drop_node(id);
    }
    drop(m);
    forget_layout(doc);
}

/// Blitz never revisits the layout of a row or group once it is in a table, so
/// what it knew from before would point at boxes that have moved.
fn forget_layout(doc: &mut BaseDocument) {
    let mut todo = vec![doc.root_element().id];
    while let Some(node) = todo.pop().and_then(|id| doc.get_node(id)) {
        node.layout_children.take();
        todo.extend(&node.children);
    }
}

fn find(doc: &BaseDocument, root: NodeId, gaps: &mut Vec<Gap>) {
    // Not recursive: a sender decides how deep the document goes.
    let mut todo = vec![root];
    while let Some(id) = todo.pop() {
        let Some(node) = doc.get_node(id) else { continue };
        let Some(display) = node.display_style().filter(|d| d.outside() != DisplayOutside::None) else { continue };
        let inside = display.inside();
        todo.extend(&node.children);
        // These have rules of their own, or take their parent's.
        if matches!(inside, DisplayInside::Contents | DisplayInside::Flex | DisplayInside::Grid) {
            continue;
        }
        let mut run: Option<Gap> = None;
        for child in &node.children {
            let Some(part) = part(doc, *child) else {
                // Hidden or only white space: no reason to begin or end a box.
                if let Some(run) = &mut run {
                    run.children.push(*child);
                }
                continue;
            };
            let boxes = missing(inside, part);
            if run.as_ref().is_some_and(|r| r.boxes != boxes) {
                gaps.extend(run.take());
            }
            if !boxes.is_empty() {
                run.get_or_insert(Gap { children: vec![], boxes }).children.push(*child);
            }
        }
        gaps.extend(run);
    }
}

fn part(doc: &BaseDocument, id: NodeId) -> Option<Part> {
    let node = doc.get_node(id)?;
    if let Some(text) = node.text_data() {
        return (!text.content.trim().is_empty()).then_some(Part::Content);
    }
    let display = node.display_style().filter(|d| d.outside() != DisplayOutside::None)?;
    if node.primary_styles()?.clone_position().is_absolutely_positioned() {
        return None;
    }
    Some(match display.inside() {
        DisplayInside::TableRowGroup | DisplayInside::TableHeaderGroup | DisplayInside::TableFooterGroup => Part::Group,
        DisplayInside::TableRow => Part::Row,
        DisplayInside::TableCell => Part::Cell,
        DisplayInside::TableColumn | DisplayInside::TableColumnGroup | DisplayInside::Contents => Part::Other,
        _ if display.outside() == DisplayOutside::TableCaption => Part::Other,
        _ => Part::Content,
    })
}

fn missing(parent: DisplayInside, child: Part) -> &'static [&'static str] {
    use Part::*;
    match (parent, child) {
        (_, Other) => &[],
        (DisplayInside::Table, Group | Row) => &[],
        (DisplayInside::TableRowGroup | DisplayInside::TableHeaderGroup | DisplayInside::TableFooterGroup, Row) => &[],
        (DisplayInside::TableRow, Cell) => &[],
        (DisplayInside::TableRow, _) => &["table-cell"],
        (DisplayInside::Table | DisplayInside::TableRowGroup | DisplayInside::TableHeaderGroup | DisplayInside::TableFooterGroup, Cell) => {
            &["table-row"]
        }
        (DisplayInside::Table | DisplayInside::TableRowGroup | DisplayInside::TableHeaderGroup | DisplayInside::TableFooterGroup, _) => {
            &["table-row", "table-cell"]
        }
        (_, Group | Row) => &["table"],
        (_, Cell) => &["table", "table-row"],
        (_, Content) => &[],
    }
}
