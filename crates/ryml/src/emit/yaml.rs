use crate::{NodeId, NodeType, TagDirective};

use super::scalar;
use super::style;
use super::{EmitError, Emitter, FlowPws, Pws, TreeRead, Writer};
use super::{scalar as scalar_view, span_bytes};

fn block_key() -> NodeType {
    NodeType::KEY_LITERAL | NodeType::KEY_FOLDED
}

fn block_val() -> NodeType {
    NodeType::VAL_LITERAL | NodeType::VAL_FOLDED
}

pub(crate) fn emit<T: TreeRead, W: Writer>(
    tree: &T,
    id: NodeId,
    em: &mut Emitter<W>,
) -> Result<(), EmitError> {
    let ty = tree.node(id).ty();
    let has_parent = tree.node(id).parent().is_some();
    let emit_key = has_parent && ty.has_key() && em.opts.has(super::EmitOptions::NONROOT_KEY);
    let emit_dash = has_parent
        && !ty.has_key()
        && !ty.is_doc()
        && em.opts.has(super::EmitOptions::NONROOT_DASH);

    if emit_key {
        block_map_open(tree, id, em)?;
        em.ilevel += 1;
    } else if emit_dash {
        block_seq_open(tree, id, em)?;
        em.ilevel += 1;
    } else {
        top_open(tree, id, em)?;
    }

    if ty.is_stream() {
        visit_stream(tree, id, em)?;
    } else if ty.is_doc() {
        visit_doc(tree, id, em)?;
    } else if ty.is_container() {
        block_container(tree, id, em)?;
    } else if ty.has_val() {
        doc_val(tree, id, em)?;
    }

    if emit_key || emit_dash {
        em.ilevel -= 1;
        block_close(em);
    } else {
        top_close(ty, em);
    }

    if ty.is_flow_mlx() {
        em.newl()?;
    } else if tree.node(id).parent().is_none() || emit_dash || emit_key || !ty.is_val() {
        em.write_pws(Pws::None)?;
    }
    Ok(())
}

fn ancestor_doc<T: TreeRead>(tree: &T, mut id: NodeId) -> NodeId {
    loop {
        let node = tree.node(id);
        if node.ty().is_doc() {
            return id;
        }
        let Some(parent) = node.parent() else {
            return id;
        };
        id = parent;
    }
}

fn write_directives<T: TreeRead, W: Writer>(
    tree: &T,
    next: NodeId,
    em: &mut Emitter<W>,
) -> Result<(), EmitError> {
    let doc = ancestor_doc(tree, next);
    let directives: &[TagDirective] = tree.directives();
    let first = directives.iter().position(|item| item.doc_id == doc);
    if let Some(first) = first {
        let parent = tree.node(next).parent();
        let is_first = parent.and_then(|id| tree.node(id).first_child()) == Some(next);
        if !is_first {
            em.write_pws(Pws::Newl)?;
            em.write(b"...")?;
        }
        for directive in &directives[first..] {
            if directive.doc_id != doc {
                break;
            }
            em.write_pws(Pws::None)?;
            em.write(b"%TAG ")?;
            em.write(span_bytes(tree, Some(directive.handle)))?;
            em.byte(b' ')?;
            em.write(span_bytes(tree, Some(directive.prefix)))?;
            em.pend(Pws::Newl);
        }
    }
    Ok(())
}

fn visit_stream<T: TreeRead, W: Writer>(
    tree: &T,
    id: NodeId,
    em: &mut Emitter<W>,
) -> Result<(), EmitError> {
    let first = tree.node(id).first_child();
    if let Some(child) = first {
        write_directives(tree, child, em)?;
    }
    em.depth += 1;
    let mut child = first;
    while let Some(current) = child {
        let ty = tree.node(current).ty();
        em.ilevel = 0;
        em.write_pws(Pws::None)?;
        top_open(tree, current, em)?;
        visit_doc(tree, current, em)?;
        top_close(ty, em);
        if ty.is_val() {
            if ty.has_any(NodeType::VALNIL) {
                em.pend(Pws::Newl);
            }
        } else if ty.is_container() && ty.is_flow() {
            em.pend(Pws::Newl);
        }
        child = tree.node(current).next_sibling();
        if let Some(next) = child {
            write_directives(tree, next, em)?;
        }
    }
    em.depth -= 1;
    Ok(())
}

fn block_container<T: TreeRead, W: Writer>(
    tree: &T,
    id: NodeId,
    em: &mut Emitter<W>,
) -> Result<(), EmitError> {
    let mut ty = tree.node(id).ty();
    if ty.has_none(NodeType::CONTAINER_STYLE) {
        ty.add(if tree.node(id).first_child().is_none() {
            NodeType::FLOW_SL
        } else {
            NodeType::BLOCK
        });
    }
    em.write_pws(Pws::None)?;
    if ty.is_flow_sl() {
        flow_sl(tree, id, em)
    } else if ty.is_flow_mlx() {
        flow_ml(tree, id, em)
    } else {
        block(tree, id, em)
    }
}

fn flow_container<T: TreeRead, W: Writer>(
    tree: &T,
    id: NodeId,
    em: &mut Emitter<W>,
) -> Result<(), EmitError> {
    let mut ty = tree.node(id).ty();
    if ty.has_none(NodeType::CONTAINER_STYLE) {
        ty.add(NodeType::FLOW_SL);
    }
    em.write_pws(Pws::None)?;
    if ty.is_flow_mlx() {
        flow_ml(tree, id, em)
    } else {
        flow_sl(tree, id, em)
    }
}

fn doc_val<T: TreeRead, W: Writer>(
    tree: &T,
    id: NodeId,
    em: &mut Emitter<W>,
) -> Result<(), EmitError> {
    let ty = tree.node(id).ty();
    let val = scalar_view(tree, tree.node(id).val());
    let mut val_style = ty.val_style();
    let ambiguous = (ty.has_any(NodeType::VAL_PLAIN) || val_style.is_notype())
        && (val.bytes.starts_with(b"...") || val.bytes.starts_with(b"---"));
    if ambiguous {
        em.ilevel += 1;
        if em.pws != Pws::None {
            em.pend(Pws::Newl);
        } else {
            em.indent(em.ilevel)?;
        }
    }
    em.write_pws(Pws::None)?;
    if ty.is_val_ref() {
        em.write_ref(val.bytes)?;
    } else {
        if val_style.is_notype() {
            val_style = style::choose_yaml(val, false);
        }
        scalar::block(em, val.bytes, val_style)?;
    }
    if ambiguous {
        em.ilevel -= 1;
    }
    Ok(())
}

fn visit_doc<T: TreeRead, W: Writer>(
    tree: &T,
    id: NodeId,
    em: &mut Emitter<W>,
) -> Result<(), EmitError> {
    let ty = tree.node(id).ty();
    if ty.is_container() {
        block_container(tree, id, em)
    } else if ty.is_val() {
        doc_val(tree, id, em)
    } else {
        Ok(())
    }
}

fn top_open<T: TreeRead, W: Writer>(
    tree: &T,
    id: NodeId,
    em: &mut Emitter<W>,
) -> Result<(), EmitError> {
    let node = tree.node(id);
    let ty = node.ty();
    if ty.is_doc() && node.parent().is_some() {
        em.write(b"---")?;
        em.pend(Pws::Space);
    }
    if ty.has_val_anchor() {
        em.write_pws(Pws::Space)?;
        em.byte(b'&')?;
        em.write(span_bytes(tree, node.val().anchor()))?;
    }
    if ty.has_val_tag() {
        em.write_pws(Pws::Space)?;
        let tag = span_bytes(tree, node.val().tag());
        em.write_tag(tag)?;
    }
    if em.pws == Pws::Space {
        if ty.has_val() {
            let val = scalar_view(tree, node.val());
            if ty.is_val_plain() && val.bytes.is_empty() {
                em.pend(Pws::None);
            }
        } else if !ty.is_flow() {
            em.pend(Pws::Newl);
        }
    }
    Ok(())
}

fn top_close<W: Writer>(ty: NodeType, em: &mut Emitter<W>) {
    if ty.is_val()
        && (!ty.has_any(NodeType::VALNIL) || ty.has_any(NodeType::VALTAG | NodeType::VALANCH))
    {
        em.pend(Pws::Newl);
    }
}

fn flow_seq_open<T: TreeRead, W: Writer>(
    tree: &T,
    id: NodeId,
    em: &mut Emitter<W>,
) -> Result<(), EmitError> {
    let node = tree.node(id);
    let ty = node.ty();
    em.write_pws(Pws::None)?;
    if ty.has_any(NodeType::VALANCH) {
        em.write_pws(Pws::Space)?;
        em.byte(b'&')?;
        em.write(span_bytes(tree, node.val().anchor()))?;
    }
    if ty.has_any(NodeType::VALTAG) {
        em.write_pws(Pws::Space)?;
        let tag = span_bytes(tree, node.val().tag());
        em.write_tag(tag)?;
    }
    Ok(())
}

fn flow_map_open<T: TreeRead, W: Writer>(
    tree: &T,
    id: NodeId,
    em: &mut Emitter<W>,
) -> Result<(), EmitError> {
    let node = tree.node(id);
    let mut ty = node.ty();
    em.write_pws(Pws::None)?;
    if ty.has_any(NodeType::KEYANCH) {
        em.write_pws(Pws::Space)?;
        em.byte(b'&')?;
        em.write(span_bytes(tree, node.key().anchor()))?;
    }
    if ty.has_any(NodeType::KEYTAG) {
        em.write_pws(Pws::Space)?;
        let tag = span_bytes(tree, node.key().tag());
        em.write_tag(tag)?;
    }
    let key = scalar_view(tree, node.key());
    if ty.has_any(NodeType::KEYREF) {
        em.write_pws(Pws::Space)?;
        em.write_ref(key.bytes)?;
    } else {
        em.write_pws(Pws::None)?;
        let mask = NodeType::KEY_STYLE & !block_key();
        if ty.has_none(mask) {
            ty.add(style::choose_yaml(key, true) & mask);
        }
        scalar::flow(em, key.bytes, ty & mask)?;
    }
    em.write_pws(Pws::Space)?;
    em.byte(b':')?;
    if ty.has_any(NodeType::VALANCH) {
        em.write_pws(Pws::Space)?;
        em.byte(b'&')?;
        em.write(span_bytes(tree, node.val().anchor()))?;
    }
    if ty.has_any(NodeType::VALTAG) {
        em.write_pws(Pws::Space)?;
        let tag = span_bytes(tree, node.val().tag());
        em.write_tag(tag)?;
    }
    Ok(())
}

fn start_flow_ml<T: TreeRead, W: Writer>(tree: &T, id: NodeId, em: &mut Emitter<W>) -> bool {
    if em.flow_pws.active {
        return false;
    }
    let mut ty = tree.node(id).ty();
    if em.opts.has(super::EmitOptions::FORCE_FLOW_SPC) {
        ty.add(NodeType::FLOW_SPC);
    }
    em.flow_pws.start(ty, em.opts.max_cols);
    true
}

fn setup_flow_sl<T: TreeRead, W: Writer>(tree: &T, id: NodeId, em: &Emitter<W>) -> FlowPws {
    if em.flow_pws.active {
        return em.flow_pws;
    }
    let mut ty = tree.node(id).ty();
    if em.opts.has(super::EmitOptions::FORCE_FLOW_SPC) {
        ty.add(NodeType::FLOW_SPC);
    }
    let mut pws = FlowPws::default();
    pws.start(ty, 0);
    pws
}

fn flow_close_sl<W: Writer>(
    is_last: bool,
    pend_after: Pws,
    em: &mut Emitter<W>,
) -> Result<(), EmitError> {
    if !is_last {
        em.write_pws(pend_after)?;
        em.byte(b',')?;
    }
    Ok(())
}

fn flow_close_ml<W: Writer>(
    is_last: bool,
    pend_after: Pws,
    em: &mut Emitter<W>,
) -> Result<(), EmitError> {
    if !is_last {
        em.write_pws(pend_after)?;
        em.byte(b',')?;
    } else {
        em.pend(Pws::Newl);
    }
    Ok(())
}

fn block_seq_open<T: TreeRead, W: Writer>(
    tree: &T,
    id: NodeId,
    em: &mut Emitter<W>,
) -> Result<(), EmitError> {
    let node = tree.node(id);
    let mut ty = node.ty();
    em.write_pws(Pws::None)?;
    em.write_pws(Pws::Space)?;
    em.byte(b'-')?;
    let mut annotated = false;
    if ty.has_any(NodeType::VALANCH) {
        annotated = true;
        em.write_pws(Pws::Space)?;
        em.byte(b'&')?;
        em.write(span_bytes(tree, node.val().anchor()))?;
    }
    if ty.has_any(NodeType::VALTAG) {
        annotated = true;
        em.write_pws(Pws::Space)?;
        let tag = span_bytes(tree, node.val().tag());
        em.write_tag(tag)?;
    }
    if annotated && ty.is_container() {
        if ty.has_none(NodeType::CONTAINER_STYLE) {
            ty.add(NodeType::BLOCK);
        }
        if ty.has_any(NodeType::BLOCK) && node.first_child().is_some() {
            em.pend(Pws::Newl);
        }
    }
    Ok(())
}

fn block_map_open<T: TreeRead, W: Writer>(
    tree: &T,
    id: NodeId,
    em: &mut Emitter<W>,
) -> Result<(), EmitError> {
    let node = tree.node(id);
    let mut ty = node.ty();
    let key = scalar_view(tree, node.key());
    if ty.has_none(NodeType::KEY_STYLE | NodeType::KEYREF) {
        ty.add(style::choose_yaml(key, false) & NodeType::KEY_STYLE);
    }
    em.write_pws(Pws::None)?;
    if ty.has_any(NodeType::KEYANCH) {
        em.write_pws(Pws::Space)?;
        em.byte(b'&')?;
        em.write(span_bytes(tree, node.key().anchor()))?;
    }
    if ty.has_any(NodeType::KEYTAG) {
        em.write_pws(Pws::Space)?;
        let tag = span_bytes(tree, node.key().tag());
        em.write_tag(tag)?;
    }
    if ty.has_any(NodeType::KEYREF) {
        em.write_pws(Pws::Space)?;
        em.write_ref(key.bytes)?;
    } else {
        em.write_pws(Pws::None)?;
        if ty.has_none(block_key()) {
            scalar::block(em, key.bytes, ty.key_style())?;
        } else {
            em.write(b"? ")?;
            scalar::block(em, key.bytes, ty.key_style())?;
            em.pend(Pws::Newl);
        }
    }
    em.write_pws(Pws::Space)?;
    em.byte(b':')?;
    if ty.has_any(NodeType::VALANCH) {
        em.write_pws(Pws::Space)?;
        em.byte(b'&')?;
        em.write(span_bytes(tree, node.val().anchor()))?;
    }
    if ty.has_any(NodeType::VALTAG) {
        em.write_pws(Pws::Space)?;
        let tag = span_bytes(tree, node.val().tag());
        em.write_tag(tag)?;
    }
    if ty.is_container() && node.first_child().is_some() {
        if ty.has_none(NodeType::CONTAINER_STYLE) {
            ty.add(NodeType::BLOCK);
        }
        if ty.is_block() {
            em.pend(Pws::Newl);
        }
    }
    Ok(())
}

fn block_close<W: Writer>(em: &mut Emitter<W>) {
    em.pend(Pws::Newl);
}

fn block_seq<T: TreeRead, W: Writer>(
    tree: &T,
    id: NodeId,
    em: &mut Emitter<W>,
) -> Result<(), EmitError> {
    let mut child = tree.node(id).first_child();
    let empty = child.is_none();
    while let Some(current) = child {
        let ty = tree.node(current).ty();
        block_seq_open(tree, current, em)?;
        if ty.is_val() {
            em.write_pws(Pws::None)?;
            let val = scalar_view(tree, tree.node(current).val());
            if ty.is_val_ref() {
                em.write_ref(val.bytes)?;
            } else {
                let val_style = if ty.is_val_styled() {
                    ty.val_style()
                } else {
                    style::choose_yaml(val, false)
                };
                scalar::block(em, val.bytes, val_style)?;
            }
        } else if ty.is_container() {
            em.depth += 1;
            em.ilevel += 1;
            block_container(tree, current, em)?;
            em.depth -= 1;
            em.ilevel -= 1;
        }
        block_close(em);
        child = tree.node(current).next_sibling();
    }
    if empty {
        em.write_pws(Pws::None)?;
        em.write(b"[]")?;
    }
    Ok(())
}

fn block_map<T: TreeRead, W: Writer>(
    tree: &T,
    id: NodeId,
    em: &mut Emitter<W>,
) -> Result<(), EmitError> {
    let mut child = tree.node(id).first_child();
    let empty = child.is_none();
    while let Some(current) = child {
        let ty = tree.node(current).ty();
        block_map_open(tree, current, em)?;
        if ty.is_keyval() {
            em.write_pws(Pws::None)?;
            let val = scalar_view(tree, tree.node(current).val());
            if ty.is_val_ref() {
                em.write_ref(val.bytes)?;
            } else {
                let val_style = if ty.is_val_styled() {
                    ty.val_style()
                } else {
                    style::choose_yaml(val, false)
                };
                scalar::block(em, val.bytes, val_style)?;
            }
        } else if ty.is_container() {
            em.depth += 1;
            em.ilevel += 1;
            block_container(tree, current, em)?;
            em.depth -= 1;
            em.ilevel -= 1;
        }
        block_close(em);
        child = tree.node(current).next_sibling();
    }
    if empty {
        em.write_pws(Pws::None)?;
        em.write(b"{}")?;
    }
    Ok(())
}

fn flow_sl_seq<T: TreeRead, W: Writer>(
    tree: &T,
    id: NodeId,
    em: &mut Emitter<W>,
) -> Result<(), EmitError> {
    let pws = setup_flow_sl(tree, id, em);
    em.byte(b'[')?;
    let last = tree.node(id).last_child();
    let mut child = tree.node(id).first_child();
    while let Some(current) = child {
        let ty = tree.node(current).ty();
        flow_seq_open(tree, current, em)?;
        if ty.has_any(NodeType::VAL) {
            write_flow_val(tree, current, ty, em)?;
        } else if ty.has_any(NodeType::SEQ | NodeType::MAP) {
            em.depth += 1;
            flow_container(tree, current, em)?;
            em.depth -= 1;
        }
        flow_close_sl(Some(current) == last, pws.next(em.col), em)?;
        child = tree.node(current).next_sibling();
    }
    em.byte(b']')
}

fn flow_ml_seq<T: TreeRead, W: Writer>(
    tree: &T,
    id: NodeId,
    em: &mut Emitter<W>,
) -> Result<(), EmitError> {
    em.byte(b'[')?;
    em.pend(Pws::Newl);
    if em.opts.has(super::EmitOptions::INDENT_FLOW_ML) {
        em.ilevel += 1;
    }
    let stop = start_flow_ml(tree, id, em);
    let last = tree.node(id).last_child();
    let mut child = tree.node(id).first_child();
    while let Some(current) = child {
        let ty = tree.node(current).ty();
        flow_seq_open(tree, current, em)?;
        if ty.is_val() {
            write_flow_val(tree, current, ty, em)?;
        } else if ty.is_container() {
            em.depth += 1;
            flow_container(tree, current, em)?;
            em.depth -= 1;
        }
        flow_close_ml(Some(current) == last, em.flow_pws.next(em.col), em)?;
        child = tree.node(current).next_sibling();
    }
    if stop {
        em.flow_pws.stop();
    }
    if em.opts.has(super::EmitOptions::INDENT_FLOW_ML) {
        em.ilevel -= 1;
    }
    em.write_pws(Pws::None)?;
    em.byte(b']')
}

fn flow_sl_map<T: TreeRead, W: Writer>(
    tree: &T,
    id: NodeId,
    em: &mut Emitter<W>,
) -> Result<(), EmitError> {
    let pws = setup_flow_sl(tree, id, em);
    em.byte(b'{')?;
    let last = tree.node(id).last_child();
    let mut child = tree.node(id).first_child();
    while let Some(current) = child {
        let ty = tree.node(current).ty();
        flow_map_open(tree, current, em)?;
        if ty.has_val() {
            write_flow_val(tree, current, ty, em)?;
        } else if ty.is_container() {
            em.depth += 1;
            flow_container(tree, current, em)?;
            em.depth -= 1;
        }
        flow_close_sl(Some(current) == last, pws.next(em.col), em)?;
        child = tree.node(current).next_sibling();
    }
    em.write_pws(Pws::None)?;
    em.byte(b'}')
}

fn flow_ml_map<T: TreeRead, W: Writer>(
    tree: &T,
    id: NodeId,
    em: &mut Emitter<W>,
) -> Result<(), EmitError> {
    em.byte(b'{')?;
    em.pend(Pws::Newl);
    if em.opts.has(super::EmitOptions::INDENT_FLOW_ML) {
        em.ilevel += 1;
    }
    let stop = start_flow_ml(tree, id, em);
    let last = tree.node(id).last_child();
    let mut child = tree.node(id).first_child();
    while let Some(current) = child {
        let ty = tree.node(current).ty();
        flow_map_open(tree, current, em)?;
        if ty.has_val() {
            write_flow_val(tree, current, ty, em)?;
        } else if ty.is_container() {
            em.depth += 1;
            flow_container(tree, current, em)?;
            em.depth -= 1;
        }
        flow_close_ml(Some(current) == last, em.flow_pws.next(em.col), em)?;
        child = tree.node(current).next_sibling();
    }
    if stop {
        em.flow_pws.stop();
    }
    if em.opts.has(super::EmitOptions::INDENT_FLOW_ML) {
        em.ilevel -= 1;
    }
    em.write_pws(Pws::None)?;
    em.byte(b'}')
}

fn write_flow_val<T: TreeRead, W: Writer>(
    tree: &T,
    id: NodeId,
    ty: NodeType,
    em: &mut Emitter<W>,
) -> Result<(), EmitError> {
    em.write_pws(Pws::None)?;
    let val = scalar_view(tree, tree.node(id).val());
    if ty.is_val_ref() {
        return em.write_ref(val.bytes);
    }
    let mask = NodeType::VAL_STYLE & !block_val();
    let val_style = if ty.has_none(mask) {
        style::choose_yaml(val, true) & mask
    } else {
        ty & mask
    };
    scalar::flow(em, val.bytes, val_style)
}

fn block<T: TreeRead, W: Writer>(
    tree: &T,
    id: NodeId,
    em: &mut Emitter<W>,
) -> Result<(), EmitError> {
    if em.depth > em.opts.max_depth {
        return Err(EmitError::MaxDepth { node: id });
    }
    if tree.node(id).ty().is_seq() {
        block_seq(tree, id, em)
    } else {
        block_map(tree, id, em)
    }
}

fn flow_sl<T: TreeRead, W: Writer>(
    tree: &T,
    id: NodeId,
    em: &mut Emitter<W>,
) -> Result<(), EmitError> {
    if em.depth > em.opts.max_depth {
        return Err(EmitError::MaxDepth { node: id });
    }
    if tree.node(id).ty().is_seq() {
        flow_sl_seq(tree, id, em)
    } else {
        flow_sl_map(tree, id, em)
    }
}

fn flow_ml<T: TreeRead, W: Writer>(
    tree: &T,
    id: NodeId,
    em: &mut Emitter<W>,
) -> Result<(), EmitError> {
    if em.depth > em.opts.max_depth {
        return Err(EmitError::MaxDepth { node: id });
    }
    if tree.node(id).ty().is_seq() {
        flow_ml_seq(tree, id, em)
    } else {
        flow_ml_map(tree, id, em)
    }
}
