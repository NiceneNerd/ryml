//! Benchmark-only C ABI for the upstream Google Benchmark harness.

use ryml::parse::{
    ParserOptions, TreeHandler, parse_in_place, parse_json_in_place, parse_json_tree_with,
    parse_reusing_with, parse_tree_with,
};
use ryml::{EmitOptions, Tree, emit_json, emit_yaml};
use std::ptr;
use std::slice;

fn options(nofilter: bool) -> ParserOptions {
    ParserOptions::default().scalar_filtering(!nofilter)
}

unsafe fn input<'a>(src: *const u8, len: usize) -> &'a [u8] {
    if len == 0 {
        &[]
    } else {
        // SAFETY: the C++ benchmark keeps its source alive for every call.
        unsafe { slice::from_raw_parts(src, len) }
    }
}

unsafe fn input_mut<'a>(src: *mut u8, len: usize) -> &'a mut [u8] {
    if len == 0 {
        &mut []
    } else {
        // SAFETY: the C++ benchmark resets and exclusively owns this buffer.
        unsafe { slice::from_raw_parts_mut(src, len) }
    }
}

fn box_tree(tree: Tree) -> *mut Tree {
    Box::into_raw(Box::new(tree))
}

/// Parse an immutable source into an owning tree. Returns null on error.
///
/// # Safety
/// `src` must point to `len` readable bytes that remain alive for the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rymlrs_parse(
    src: *const u8,
    len: usize,
    json: bool,
    nofilter: bool,
) -> *mut Tree {
    // SAFETY: upheld by the benchmark's source lifetime.
    let src = unsafe { input(src, len) };
    let result = if json {
        parse_json_tree_with(src, options(nofilter))
    } else {
        parse_tree_with(src, options(nofilter))
    };
    result.map_or(ptr::null_mut(), box_tree)
}

/// Parse a mutable source in place into a new tree. Returns null on error.
///
/// # Safety
/// `src` must point to `len` writable bytes exclusively owned for the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rymlrs_parse_inplace(
    src: *mut u8,
    len: usize,
    json: bool,
    nofilter: bool,
) -> *mut Tree {
    let Ok(tree) = Tree::new() else {
        return ptr::null_mut();
    };
    let Ok(mut sink) = TreeHandler::from_tree(tree) else {
        return ptr::null_mut();
    };
    // SAFETY: upheld by the benchmark's mutable source lifetime.
    let src = unsafe { input_mut(src, len) };
    let opts = options(nofilter);
    if sink.reserve_from_source(src, opts).is_err() {
        return ptr::null_mut();
    }
    let result = if json {
        parse_json_in_place(sink, src, opts)
    } else {
        parse_in_place(sink, src, opts)
    };
    result.map_or(ptr::null_mut(), |sink| box_tree(sink.into_tree()))
}

/// Allocate a tree with node capacity reserved outside a timed parse.
#[unsafe(no_mangle)]
pub extern "C" fn rymlrs_tree_with_capacity(capacity: usize) -> *mut Tree {
    Tree::with_capacity(capacity).map_or(ptr::null_mut(), box_tree)
}

/// Clear a reusable tree and optionally reserve nodes outside a timed parse.
///
/// # Safety
/// `tree` must be a live pointer returned by this library and exclusively owned.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rymlrs_tree_prepare(tree: *mut Tree, capacity: usize) -> bool {
    if tree.is_null() {
        return false;
    }
    // SAFETY: the benchmark exclusively owns the tree.
    let tree = unsafe { &mut *tree };
    if tree.clear().is_err() {
        return false;
    }
    tree.clear_arena();
    capacity == 0 || tree.reserve(capacity).is_ok()
}

/// Consume a tree and reuse its allocations for an immutable-source parse.
/// The old pointer is always consumed. Returns null on error.
///
/// # Safety
/// `tree` must transfer ownership of a live tree returned by this library.
/// `src` must point to `len` readable bytes that remain alive for the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rymlrs_parse_reusing(
    tree: *mut Tree,
    src: *const u8,
    len: usize,
    json: bool,
    nofilter: bool,
) -> *mut Tree {
    if tree.is_null() {
        return ptr::null_mut();
    }
    // SAFETY: this function takes unique ownership of the boxed tree.
    let tree = unsafe { Box::from_raw(tree) };
    // SAFETY: upheld by the benchmark's source lifetime.
    let src = unsafe { input(src, len) };
    let result = if json {
        ryml::parse::parse_json_reusing_with(*tree, src, options(nofilter))
    } else {
        parse_reusing_with(*tree, src, options(nofilter))
    };
    result.map_or(ptr::null_mut(), box_tree)
}

/// Free a tree returned by this library.
///
/// # Safety
/// `tree` must be null or a pointer returned by this library that is freed once.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rymlrs_tree_free(tree: *mut Tree) {
    if !tree.is_null() {
        // SAFETY: the pointer came from Box::into_raw and is consumed once.
        drop(unsafe { Box::from_raw(tree) });
    }
}

enum SessionState {
    Empty,
    Tree(Tree),
    Ready(TreeHandler),
}

/// Reusable parser storage prepared outside the timed region.
pub struct Session {
    state: SessionState,
    buf: Vec<u8>,
    json: bool,
    nofilter: bool,
    arena: bool,
}

/// Create reusable parser storage.
#[unsafe(no_mangle)]
pub extern "C" fn rymlrs_session_new(json: bool, nofilter: bool, arena: bool) -> *mut Session {
    Box::into_raw(Box::new(Session {
        state: SessionState::Empty,
        buf: Vec::new(),
        json,
        nofilter,
        arena,
    }))
}

/// Reset the source and prepare the tree outside a timed in-place parse.
/// Returns false on allocation failure or if a prepared parse was not run.
///
/// # Safety
/// `session` must be a live session pointer exclusively owned for the call.
/// `src` must point to `len` readable bytes that remain alive for the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rymlrs_session_prepare(
    session: *mut Session,
    src: *const u8,
    len: usize,
    capacity: usize,
) -> bool {
    if session.is_null() {
        return false;
    }
    // SAFETY: the benchmark exclusively owns the session.
    let session = unsafe { &mut *session };
    let state = std::mem::replace(&mut session.state, SessionState::Empty);
    let tree = match state {
        SessionState::Empty if capacity > 0 => Tree::with_capacity(capacity),
        SessionState::Empty => Tree::new(),
        SessionState::Tree(mut tree) => {
            if session.arena {
                session.buf = tree.take_source().unwrap_or_default();
            }
            if capacity > 0 && tree.reserve(capacity).is_err() {
                session.state = SessionState::Tree(tree);
                return false;
            }
            Ok(tree)
        }
        SessionState::Ready(_) => {
            session.state = state;
            return false;
        }
    };
    let Ok(tree) = tree else {
        return false;
    };
    let Ok(sink) = TreeHandler::from_tree(tree) else {
        return false;
    };
    if !session.arena {
        // SAFETY: upheld by the benchmark's source lifetime.
        let src = unsafe { input(src, len) };
        session.buf.clear();
        if session.buf.try_reserve(src.len()).is_err() {
            session.state = SessionState::Tree(sink.into_tree());
            return false;
        }
        session.buf.extend_from_slice(src);
    }
    session.state = SessionState::Ready(sink);
    true
}

/// Run a prepared in-place parse. Returns false on error.
///
/// # Safety
/// `session` must be a live session pointer exclusively owned for the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rymlrs_session_parse(session: *mut Session) -> bool {
    if session.is_null() {
        return false;
    }
    // SAFETY: the benchmark exclusively owns the session.
    let session = unsafe { &mut *session };
    if session.arena {
        return false;
    }
    let SessionState::Ready(mut sink) = std::mem::replace(&mut session.state, SessionState::Empty)
    else {
        return false;
    };
    if sink
        .reserve_from_source(&session.buf, options(session.nofilter))
        .is_err()
    {
        return false;
    }
    let result = if session.json {
        parse_json_in_place(sink, &mut session.buf, options(session.nofilter))
    } else {
        parse_in_place(sink, &mut session.buf, options(session.nofilter))
    };
    match result {
        Ok(sink) => {
            session.state = SessionState::Tree(sink.into_tree());
            true
        }
        Err(_) => false,
    }
}

/// Copy an immutable source and run a prepared arena parse. Both operations
/// are timed by the caller, matching upstream's reusable-parser benchmark.
///
/// # Safety
/// `session` must be a live arena session pointer exclusively owned for the
/// call. `src` must point to `len` readable bytes that remain alive for it.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rymlrs_session_parse_arena(
    session: *mut Session,
    src: *const u8,
    len: usize,
) -> bool {
    if session.is_null() {
        return false;
    }
    // SAFETY: the benchmark exclusively owns the session.
    let session = unsafe { &mut *session };
    if !session.arena {
        return false;
    }
    let SessionState::Ready(mut sink) = std::mem::replace(&mut session.state, SessionState::Empty)
    else {
        return false;
    };
    // SAFETY: upheld by the benchmark's source lifetime.
    let src = unsafe { input(src, len) };
    session.buf.clear();
    if session.buf.try_reserve(src.len()).is_err() {
        return false;
    }
    session.buf.extend_from_slice(src);
    if sink
        .reserve_from_source(&session.buf, options(session.nofilter))
        .is_err()
    {
        return false;
    }
    let result = if session.json {
        parse_json_in_place(sink, &mut session.buf, options(session.nofilter))
    } else {
        parse_in_place(sink, &mut session.buf, options(session.nofilter))
    };
    match result {
        Ok(sink) => {
            let mut tree = sink.into_tree();
            tree.set_source(std::mem::take(&mut session.buf));
            session.state = SessionState::Tree(tree);
            true
        }
        Err(_) => false,
    }
}

/// Take the latest tree from a session, leaving it empty. Returns null if no
/// parsed tree is available.
///
/// # Safety
/// `session` must be a live session pointer exclusively owned for the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rymlrs_session_take(session: *mut Session) -> *mut Tree {
    if session.is_null() {
        return ptr::null_mut();
    }
    // SAFETY: the benchmark exclusively owns the session.
    let session = unsafe { &mut *session };
    match std::mem::replace(&mut session.state, SessionState::Empty) {
        SessionState::Tree(tree) => box_tree(tree),
        state => {
            session.state = state;
            ptr::null_mut()
        }
    }
}

/// Free reusable parser storage and any tree it contains.
///
/// # Safety
/// `session` must be null or a pointer returned by `rymlrs_session_new` that is
/// freed exactly once.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rymlrs_session_free(session: *mut Session) {
    if !session.is_null() {
        // SAFETY: the pointer came from Box::into_raw and is consumed once.
        drop(unsafe { Box::from_raw(session) });
    }
}

/// Emit into a caller buffer and return the required size. Returns usize::MAX
/// on error. If the buffer is too small, resize it and call again.
///
/// # Safety
/// `tree` must be a live tree pointer. `out` must point to `capacity` writable
/// bytes, and the tree and output must remain valid for the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rymlrs_emit(
    tree: *const Tree,
    json: bool,
    out: *mut u8,
    capacity: usize,
) -> usize {
    if tree.is_null() {
        return usize::MAX;
    }
    // SAFETY: the benchmark keeps the parsed tree alive during emission.
    let tree = unsafe { &*tree };
    // SAFETY: the benchmark supplies a writable buffer of the given capacity.
    let out = unsafe { input_mut(out, capacity) };
    let result = if json {
        emit_json(tree, tree.root(), EmitOptions::default(), out)
    } else {
        emit_yaml(tree, tree.root(), EmitOptions::default(), out)
    };
    result.map_or(usize::MAX, |outcome| outcome.required)
}
