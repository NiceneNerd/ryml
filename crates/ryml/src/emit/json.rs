use crate::{NodeId, NodeType};

use super::scalar;
use super::{EmitError, Emitter, TreeRead, Writer, scalar as scalar_view};

fn json_type(mut ty: NodeType) -> NodeType {
    let ml_bits = NodeType::BLOCK | (NodeType::STREAM & !NodeType::SEQ);
    let sl_bits = NodeType::CONTAINER_STYLE & !NodeType::FLOW_SPC;
    if ty.has_any(ml_bits) {
        ty.rem(NodeType::BLOCK);
        ty.add(NodeType::FLOW_ML1);
    } else if ty.has_any(NodeType::SEQ | NodeType::MAP) && ty.has_none(sl_bits) {
        ty.add(NodeType::FLOW_SL);
    }
    ty
}

pub(crate) fn emit<T: TreeRead, W: Writer>(
    tree: &T,
    id: NodeId,
    em: &mut Emitter<W>,
) -> Result<(), EmitError> {
    let mut ty = tree.node(id).ty();
    if ty.is_stream() && em.opts.has(super::EmitOptions::JSON_STREAM) {
        return Err(EmitError::JsonStream { node: id });
    }
    if tree.node(id).parent().is_some() && !em.opts.has(super::EmitOptions::NONROOT_KEY) {
        ty.rem(NodeType::KEY | NodeType::KEY_STYLE);
    }
    ty = json_type(ty);
    if ty.is_flow_mlx() {
        visit_ml(tree, id, ty, 0, em)?;
        em.newl()
    } else {
        visit_sl(tree, id, ty, 0, em)?;
        if ty.has_key() {
            em.newl()?;
        }
        Ok(())
    }
}

fn check_anchor<W: Writer>(id: NodeId, ty: NodeType, em: &Emitter<W>) -> Result<(), EmitError> {
    if em.opts.has(super::EmitOptions::JSON_ANCHOR)
        && ty.has_any(NodeType::VALREF | NodeType::KEYREF)
    {
        return Err(EmitError::JsonAnchor { node: id });
    }
    Ok(())
}

fn visit_sl<T: TreeRead, W: Writer>(
    tree: &T,
    id: NodeId,
    mut ty: NodeType,
    depth: u32,
    em: &mut Emitter<W>,
) -> Result<(), EmitError> {
    if depth > em.opts.max_depth {
        return Err(EmitError::MaxDepth { node: id });
    }
    check_anchor(id, ty, em)?;
    if ty.has_any(NodeType::KEY) {
        write_key(tree, id, ty, em)?;
        em.write(b": ")?;
    }
    if ty.has_any(NodeType::VAL) {
        write_val(tree, id, ty, em)?;
    } else if ty.is_container() {
        ty = json_type(ty);
        if ty.is_seq() {
            em.byte(b'[')?;
        } else if ty.is_map() {
            em.byte(b'{')?;
        }
        let first = tree.node(id).first_child();
        let mut child = first;
        while let Some(current) = child {
            if Some(current) != first {
                if ty.has_any(NodeType::FLOW_SPC) || em.opts.has(super::EmitOptions::FORCE_FLOW_SPC)
                {
                    em.write(b", ")?;
                } else {
                    em.byte(b',')?;
                }
            }
            visit_sl(tree, current, tree.node(current).ty(), depth + 1, em)?;
            child = tree.node(current).next_sibling();
        }
        if ty.is_seq() {
            em.byte(b']')?;
        } else if ty.is_map() {
            em.byte(b'}')?;
        }
    }
    Ok(())
}

fn visit_ml<T: TreeRead, W: Writer>(
    tree: &T,
    id: NodeId,
    mut ty: NodeType,
    mut depth: u32,
    em: &mut Emitter<W>,
) -> Result<(), EmitError> {
    if depth > em.opts.max_depth {
        return Err(EmitError::MaxDepth { node: id });
    }
    check_anchor(id, ty, em)?;
    if ty.has_any(NodeType::KEY) {
        write_key(tree, id, ty, em)?;
        em.write(b": ")?;
    }
    if ty.has_any(NodeType::VAL) {
        write_val(tree, id, ty, em)?;
    } else if ty.is_container() {
        ty = json_type(ty);
        if ty.is_seq() {
            em.byte(b'[')?;
        } else if ty.is_map() {
            em.byte(b'{')?;
        }
        if tree.node(id).first_child().is_some() {
            depth += 1;
            if em.opts.has(super::EmitOptions::INDENT_FLOW_ML) {
                em.ilevel += 1;
            }
            em.newl()?;
            em.indent(em.ilevel)?;
            let first = tree.node(id).first_child();
            let mut child = first;
            while let Some(current) = child {
                if Some(current) != first {
                    em.byte(b',')?;
                    let max_cols = em.opts.max_cols as usize;
                    if ty.has_any(NodeType::FLOW_MLN) && em.col + 1 < max_cols {
                        if ty.has_any(NodeType::FLOW_SPC)
                            || em.opts.has(super::EmitOptions::FORCE_FLOW_SPC)
                        {
                            em.byte(b' ')?;
                        }
                    } else if ty.has_any(NodeType::FLOW_ML1) || em.col + 1 >= max_cols {
                        em.newl()?;
                        em.indent(em.ilevel)?;
                    }
                }
                let child_ty = tree.node(current).ty();
                if child_ty.is_flow_sl() {
                    visit_sl(tree, current, child_ty, depth, em)?;
                } else {
                    visit_ml(tree, current, child_ty, depth, em)?;
                }
                child = tree.node(current).next_sibling();
            }
            if em.opts.has(super::EmitOptions::INDENT_FLOW_ML) {
                em.ilevel -= 1;
            }
            em.newl()?;
            em.indent(em.ilevel)?;
        } else if ty.has_any(NodeType::FLOW_ML1) {
            em.newl()?;
            em.indent(em.ilevel)?;
        }
        if ty.is_seq() {
            em.byte(b']')?;
        } else if ty.is_map() {
            em.byte(b'}')?;
        }
    }
    Ok(())
}

fn write_key<T: TreeRead, W: Writer>(
    tree: &T,
    id: NodeId,
    ty: NodeType,
    em: &mut Emitter<W>,
) -> Result<(), EmitError> {
    if em.opts.has(super::EmitOptions::JSON_TAG) && ty.has_key_tag() {
        return Err(EmitError::JsonTag { node: id });
    }
    if em.opts.has(super::EmitOptions::JSON_ANCHOR) && ty.has_key_anchor() {
        return Err(EmitError::JsonAnchor { node: id });
    }
    let key = scalar_view(tree, tree.node(id).key());
    scalar::json_key(em, key.bytes)
}

fn write_val<T: TreeRead, W: Writer>(
    tree: &T,
    id: NodeId,
    ty: NodeType,
    em: &mut Emitter<W>,
) -> Result<(), EmitError> {
    if em.opts.has(super::EmitOptions::JSON_TAG) && ty.has_val_tag() {
        return Err(EmitError::JsonTag { node: id });
    }
    if em.opts.has(super::EmitOptions::JSON_ANCHOR) && ty.has_val_anchor() {
        return Err(EmitError::JsonAnchor { node: id });
    }
    let val = scalar_view(tree, tree.node(id).val());
    scalar::json_value(em, val.bytes, val.present, ty)
}
