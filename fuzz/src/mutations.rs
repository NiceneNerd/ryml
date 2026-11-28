use ryml::{NodeId, parse};

use crate::{document, inspect_tree, within_depth};

fn first_non_root(tree: &ryml::Tree) -> Option<NodeId> {
    (0..tree.size())
        .map(NodeId::new)
        .find(|&id| id != tree.root())
}

pub fn tree_mutations(data: &[u8]) {
    let Some(src) = document(data) else {
        return;
    };
    let Ok(mut tree) = parse::parse_tree(src) else {
        return;
    };
    let Ok(mut source) = parse::parse_tree(src) else {
        return;
    };
    // merge_node(), duplicate_from() and reorder() recurse over the tree.
    if !within_depth(&tree) || !within_depth(&source) {
        return;
    }

    let root = tree.root();
    let original_children: Vec<_> = tree.children(root).take(2).collect();
    let appended = tree.append_child(root).ok();
    if let Some(&second) = original_children.get(1) {
        tree.move_after(second, None);
    }
    if let Some(&first) = original_children.first() {
        let _ = std::hint::black_box(tree.duplicate(first, root, None));
        let _ = std::hint::black_box(tree.duplicate_children(first, root, None));
    }
    // A root merge may replace all destination children, so retire our
    // appended node before merging rather than risking a stale-id removal.
    if let Some(appended) = appended {
        tree.remove(appended);
    }
    tree.reorder();
    inspect_tree(&tree);

    if let Some(source_id) = first_non_root(&source) {
        let _ = std::hint::black_box(tree.duplicate_from(&source, source_id, root, None));
    }
    let source_root = source.root();
    if source.has_val(source_root) || source.is_seq(source_root) || source.is_map(source_root) {
        let _ = std::hint::black_box(tree.merge_with(&source));
    }
    if let Some(source_id) = first_non_root(&source) {
        let _ = std::hint::black_box(tree.move_from(&mut source, source_id, root, None));
    }
    inspect_tree(&tree);
    inspect_tree(&source);
}
