#![no_std]
#![no_main]
#![forbid(unsafe_code)]

use core::panic::PanicInfo;

use ryml::parse::{self, FixedParserScratch, State, TagCacheEntry};
use ryml::{
    Anchor, DuplicateFrame, FixedReferenceResolver, FixedResolverBuffers, FixedTree,
    FixedTreeScratch, GatherFrame, KnownEntry, Node, NodeId, ResolveOptions, Work,
};

fn yaml_tree(source: &mut [u8]) -> u32 {
    let mut nodes = [Node::default(); 64];
    let mut arena = [0; 256];
    let mut states = [State::default(); 32];
    let mut tags = [TagCacheEntry::default(); 8];
    let mut parser_scratch = FixedParserScratch::new(&mut states, &mut tags);
    let tree = match FixedTree::new(&mut nodes, &mut arena) {
        Ok(tree) => tree,
        Err(_) => return 1,
    };
    let mut tree = match parse::parse_fixed_tree(tree, source, &mut parser_scratch) {
        Ok(tree) => tree,
        Err(_) => return 2,
    };

    let mut anchors = [Anchor::default(); 64];
    let mut branch = [0; 64];
    let mut key_entries = [KnownEntry::default(); 64];
    let mut key_order = [None; 64];
    let mut key_unique = [None; 64];
    let mut gather = [GatherFrame::default(); 64];
    let mut work = [Work::default(); 64];
    let mut clear = [NodeId::default(); 64];
    let mut duplicate = [DuplicateFrame::default(); 64];
    let mut resolver = FixedReferenceResolver::fixed(FixedResolverBuffers {
        anchors: &mut anchors,
        branch: &mut branch,
        key_entries: &mut key_entries,
        key_order: &mut key_order,
        key_unique: &mut key_unique,
        gather: &mut gather,
        work: &mut work,
        clear: &mut clear,
        duplicate: &mut duplicate,
    });
    if resolver
        .resolve_fixed(&mut tree, source, ResolveOptions::default())
        .is_err()
    {
        return 3;
    }

    let Some(first) = tree.node(tree.root()).first_child() else {
        return 4;
    };
    let mut frames = [DuplicateFrame::default(); 16];
    let mut duplicate_scratch = FixedTreeScratch::new(&mut frames);
    let duplicated_id = match tree.duplicate_with(first, tree.root(), None, &mut duplicate_scratch)
    {
        Ok(id) => id,
        Err(_) => return 5,
    };
    tree.size() ^ duplicated_id.get()
}

fn json_tree(source: &mut [u8]) -> u32 {
    let mut nodes = [Node::default(); 32];
    let mut arena = [0; 128];
    let mut states = [State::default(); 32];
    let mut tags = [TagCacheEntry::default(); 8];
    let mut parser_scratch = FixedParserScratch::new(&mut states, &mut tags);
    let tree = match FixedTree::new(&mut nodes, &mut arena) {
        Ok(tree) => tree,
        Err(_) => return 1,
    };
    match parse::parse_fixedjson_tree(tree, source, &mut parser_scratch) {
        Ok(tree) => tree.size(),
        Err(_) => 2,
    }
}

fn yaml_events(source: &mut [u8]) -> u32 {
    let mut events = [0; 256];
    let mut arena = [0; 256];
    let mut states = [State::default(); 32];
    let mut tags = [TagCacheEntry::default(); 8];
    let mut scratch = FixedParserScratch::new(&mut states, &mut tags);
    match parse::parse_fixed_events(&mut events, &mut arena, source, &mut scratch) {
        Ok(handler) => handler.required_size_events() as u32 ^ handler.required_size_arena() as u32,
        Err(_) => 1,
    }
}

fn json_events(source: &mut [u8]) -> u32 {
    let mut events = [0; 256];
    let mut arena = [0; 256];
    let mut states = [State::default(); 32];
    let mut tags = [TagCacheEntry::default(); 8];
    let mut scratch = FixedParserScratch::new(&mut states, &mut tags);
    match parse::parse_fixedjson_events(&mut events, &mut arena, source, &mut scratch) {
        Ok(handler) => handler.required_size_events() as u32 ^ handler.required_size_arena() as u32,
        Err(_) => 1,
    }
}

fn link_probe() -> u32 {
    let mut yaml = *b"base: &base {a: 1, nested: [x, {deep: y}]}\nout:\n  copy: *base\n";
    let mut json = *br#"{"a":[1,true,null],"b":{"c":"x"}}"#;
    let mut yaml_event_source = yaml;
    let mut json_event_source = json;
    yaml_tree(&mut yaml)
        ^ json_tree(&mut json)
        ^ yaml_events(&mut yaml_event_source)
        ^ json_events(&mut json_event_source)
}

#[used]
static LINK_PROBE: fn() -> u32 = link_probe;

#[panic_handler]
fn panic(_info: &PanicInfo<'_>) -> ! {
    loop {
        core::hint::spin_loop();
    }
}
