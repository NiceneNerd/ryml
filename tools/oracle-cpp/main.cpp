// oracle-cpp - dev-only differential oracle for the Rust ryml port.
//
// Modes:
//   emit <file.yaml>
//       Phase 0 smoke: parse a YAML file into an arena-owned tree and re-emit
//       it. Proves the pinned C++ submodule (ext/rapidyaml @ 9eb7ceb2) builds
//       and runs.
//   filter <style> <indentation> <chomp> <hex-subject>
//       Phase 1 filter differential. Runs ParseEngine::filter_scalar_* on the
//       raw subject bytes (hex-encoded argv, binary-safe) in every applicable
//       mode and prints one line per mode:
//         srcdst ok <wpos> <hex>     / srcdst cap <reqlen>     / err
//         inplace ok <wpos> <hex>    / inplace cap <reqlen>    / err
//         mid ok <wpos> <hex>        / mid cap <reqlen>        / err   (dquoted)
//       "cap" lines are the same filter with a zero write capacity, so the
//       required length is reported exactly as the Rust Capacity error does.
//       Filter syntax errors are caught via a longjmp error callback and
//       reported as `err` (the C++ error position is document-relative and
//       not comparable in standalone mode; parity is error-vs-error).
//
//   json <hex-json>
//       Phase 2 JSON parser differential: as `events`, but through the
//       dedicated JSON entry point.
//   events [default|unfiltered|resolve|resolve-all] <hex-yaml>
//       Phase 2 parser differential. Parses the subject (hex-encoded argv,
//       binary-safe) in place into a mutable copy with
//       extra::ievt::EventHandlerInts<true> (resizing event/arena buffers)
//       and prints a strict flat dump. The optional mode selects parser
//       options; omitting it uses the defaults:
//         ok
//         evts <n>
//         e <slot-as-8-hex-digits>      (one per event-array slot, in order)
//         src <len>
//         s <hex of the in-place-modified source bytes>
//         arena <used-len>
//         a <hex of the used arena bytes>
//       or, when a parse error longjmps out:
//         err <offset> <line> <col>   (document-relative location)
//       The event array layout is the one from c4/yml/extra/event_ints.hpp:
//       flag-only events take one slot; WSTR/RREF events take three
//       (bits, offset, length) and set PEX2 on the following slot. String
//       offsets index the source buffer, or the arena when AREN is set.
//
//   bench-ints <file> <inner>
//       Phase 2 parser checkpoint. Restores the file bytes before each of
//       `inner` fresh, resizing integer-event parses, but leaves restoration
//       and digest calculation outside the accumulated steady-clock time.
//       Prints `ok <digest> <median-ns> <inner> <total-ns>`; the digest covers
//       the event slots, modified source and used arena from every parse, and
//       the median is the per-parse median (robust against interference).
//
//   tree-dump <hex-yaml>
//       Phase 3 canonical tree dump. Parses the subject into a tree and
//       prints one line per node with its links, type bits and the key/value
//       scalar, tag and anchor views, each marked with its origin (source or
//       arena) and hex bytes.
//
// The canonical-tree-dump subcommand lands with Phase 3.

#include <ryml.hpp>
#include <ryml_std.hpp>

#include <c4/yml/parse_engine.hpp>
#include <c4/yml/event_handler_tree.hpp>
#include <c4/yml/extra/event_handler_ints.hpp>
#include <c4/yml/extra/ints_to_testsuite.hpp>

#include <algorithm>
#include <chrono>
#include <csetjmp>
#include <cstdint>
#include <cstdio>
#include <cstdlib>
#include <cstring>
#include <fstream>
#include <sstream>
#include <string>
#include <vector>

namespace {

std::jmp_buf g_err_jmp;
bool g_had_err = false;
bool g_err_is_basic = false;
c4::yml::Location g_err_ymlloc; // captured for the events mode's strict error line

void error_parse_cb(c4::csubstr /*msg*/, c4::yml::ErrorDataParse const &errdata, void * /*user*/)
{
    g_had_err = true;
    g_err_is_basic = false;
    g_err_ymlloc = errdata.ymlloc;
    std::longjmp(g_err_jmp, 1);
}

void error_basic_cb(c4::csubstr msg, c4::yml::ErrorDataBasic const & /*errdata*/, void * /*user*/)
{
    g_had_err = true;
    g_err_is_basic = true;
    std::fprintf(stderr, "oracle internal error: %.*s\n", static_cast<int>(msg.len), msg.str);
    std::longjmp(g_err_jmp, 1);
}

void print_hex(const unsigned char *s, size_t n)
{
    static const char *dig = "0123456789abcdef";
    for(size_t i = 0; i < n; ++i)
    {
        std::fputc(dig[s[i] >> 4], stdout);
        std::fputc(dig[s[i] & 0xf], stdout);
    }
}

// The hex bytes of a buffer, as a string.
std::string hex_string(const unsigned char *s, size_t n)
{
    static const char *dig = "0123456789abcdef";
    std::string out;
    out.reserve(n * 2);
    for(size_t i = 0; i < n; ++i)
    {
        out.push_back(dig[s[i] >> 4]);
        out.push_back(dig[s[i] & 0xf]);
    }
    return out;
}

struct Engine
{
    c4::yml::Callbacks cb;
    c4::yml::Tree tree;
    c4::yml::EventHandlerTree evt;
    c4::yml::ParseEngine<c4::yml::EventHandlerTree> engine;

    // The error handlers must be installed before the tree copies the
    // Callbacks (Tree(cb) copies them at construction).
    static c4::yml::Callbacks make_cb()
    {
        c4::yml::Callbacks cb;
        cb.set_error_parse(error_parse_cb);
        cb.set_error_basic(error_basic_cb);
        return cb;
    }

    Engine()
        : cb(make_cb())
        , tree(cb)
        , evt(&tree, tree.root_id())
        , engine(&evt)
    {
    }
};

c4::yml::BlockChomp_e parse_chomp(const std::string &s)
{
    if(s == "strip") return c4::yml::CHOMP_STRIP;
    if(s == "keep") return c4::yml::CHOMP_KEEP;
    return c4::yml::CHOMP_CLIP;
}

// Run one srcdst filter with the given dst capacity; print the mode line.
// The buffer always carries guard slack: release-mode C++ `set_at` writes
// unguarded, so a zero-length dst would corrupt the heap. The slack never
// changes the reported result (driven by wpos vs dst.len) and is never
// printed for invalid results.
template <class F>
void run_srcdst(const char *label, c4::csubstr subject, size_t dst_cap, F &&fn)
{
    std::vector<char> dst(dst_cap + 4096, '\0');
    if(setjmp(g_err_jmp) != 0)
    {
        std::printf("%s err\n", label);
        return;
    }
    auto res = fn(subject, c4::substr(dst.data(), dst_cap));
    if(!res.valid())
        std::printf("%s cap %zu\n", label, res.required_len());
    else
    {
        std::printf("%s ok %zu ", label, res.str.len);
        print_hex(reinterpret_cast<const unsigned char *>(res.str.str), res.str.len);
        std::fputc('\n', stdout);
    }
}

// Run one in-place filter; buf holds the subject and slack, cap the write
// capacity.
template <class F>
void run_inplace(const char *label, const std::string &subject, size_t cap, F &&fn)
{
    std::vector<char> buf(subject.size() + 4096, '\0');
    std::memcpy(buf.data(), subject.data(), subject.size());
    if(setjmp(g_err_jmp) != 0)
    {
        std::printf("%s err\n", label);
        return;
    }
    auto res = fn(c4::substr(buf.data(), subject.size()), cap);
    if(!res.valid())
        std::printf("%s cap %zu\n", label, res.required_len());
    else
    {
        std::printf("%s ok %zu ", label, res.str.len);
        print_hex(reinterpret_cast<const unsigned char *>(res.str.str), res.str.len);
        std::fputc('\n', stdout);
    }
}

// In-place mid-extending (dquoted): FilterResultExtending reports reqlen.
template <class F>
void run_mid(const char *label, const std::string &subject, size_t cap, F &&fn)
{
    std::vector<char> buf(subject.size() + 4096, '\0');
    std::memcpy(buf.data(), subject.data(), subject.size());
    if(setjmp(g_err_jmp) != 0)
    {
        std::printf("%s err\n", label);
        return;
    }
    auto res = fn(c4::substr(buf.data(), subject.size()), cap);
    if(!res.valid())
        std::printf("%s cap %zu\n", label, res.reqlen);
    else
    {
        std::printf("%s ok %zu ", label, res.str.len);
        print_hex(reinterpret_cast<const unsigned char *>(res.str.str), res.str.len);
        std::fputc('\n', stdout);
    }
}

int hex_nibble(char c)
{
    if(c >= '0' && c <= '9') return c - '0';
    if(c >= 'a' && c <= 'f') return c - 'a' + 10;
    if(c >= 'A' && c <= 'F') return c - 'A' + 10;
    return -1;
}

std::string decode_hex(const std::string &hex, bool *ok)
{
    *ok = hex.size() % 2 == 0;
    std::string out;
    if(!*ok)
        return out;
    out.reserve(hex.size() / 2);
    for(size_t i = 0; i < hex.size(); i += 2)
    {
        const int hi = hex_nibble(hex[i]);
        const int lo = hex_nibble(hex[i + 1]);
        if(hi < 0 || lo < 0)
        {
            *ok = false;
            return {};
        }
        out.push_back(static_cast<char>((hi << 4) | lo));
    }
    return out;
}

// Phase 2: integer-event differential. See the header comment for the
// output format.
int events_main(int argc, char **argv)
{
    if(argc != 3 && argc != 4)
    {
        std::fprintf(stderr, "usage: oracle-cpp events [default|unfiltered|resolve|resolve-all] <hex-yaml>\n");
        return 2;
    }
    const char *mode = argc == 4 ? argv[2] : "default";
    const char *hex = argv[argc - 1];
    c4::yml::ParserOptions opts;
    const std::string mode_str = mode;
    if(mode_str == "unfiltered")
        opts.scalar_filtering(false);
    else if(mode_str == "resolve")
        opts.resolve_tags(true);
    else if(mode_str == "resolve-all")
        opts.resolve_tags(true).resolve_tags_all(true);
    else if(mode_str != "default")
    {
        std::fprintf(stderr, "unknown parser option mode %s\n", mode);
        return 2;
    }
    bool ok = false;
    const std::string yaml = decode_hex(hex, &ok);
    if(!ok)
    {
        std::fprintf(stderr, "invalid hex subject\n");
        return 2;
    }

    using Handler = c4::yml::extra::ievt::EventHandlerInts<true>;
    c4::yml::Callbacks cb;
    cb.set_error_parse(error_parse_cb);
    cb.set_error_basic(error_basic_cb);
    Handler handler{cb};
    c4::yml::ParseEngine<Handler> parser(&handler, opts);

    std::vector<char> buf(yaml.begin(), yaml.end());
    c4::substr src = c4::to_substr(buf);
    if(setjmp(g_err_jmp) != 0)
    {
        if(g_err_is_basic)
        {
            // Not a YAML parse error. Do not let the recorder store an
            // npos location as if it were a valid corpus result.
            return 3;
        }
        // Strict error line: document-relative offset/line/col of the error.
        std::printf("err %zu %zu %zu\n", g_err_ymlloc.offset, g_err_ymlloc.line, g_err_ymlloc.col);
        return 0;
    }
    handler.reset(src);
    parser.parse_in_place_ev("", src);

    const c4::yml::extra::ievt::Buffers b = handler.get_buffers();
    const size_t arena_used = handler.required_size_arena();
    std::printf("ok\n");
    std::printf("evts %d\n", static_cast<int>(b.evts.len));
    for(int i = 0; i < b.evts.len; ++i)
        std::printf("e %08x\n", static_cast<unsigned>(static_cast<uint32_t>(b.evts.ptr[i])));
    std::printf("src %zu\n", b.src.len);
    std::printf("s ");
    print_hex(reinterpret_cast<const unsigned char *>(b.src.str), b.src.len);
    std::fputc('\n', stdout);
    std::printf("arena %zu\n", arena_used);
    std::printf("a ");
    print_hex(reinterpret_cast<const unsigned char *>(b.arena.str), arena_used);
    std::fputc('\n', stdout);
    return 0;
}

// Phase 2: JSON integer-event differential. Same strict output as `events`,
// but through ParseEngine::parse_json_in_place_ev.
int json_main(int argc, char **argv)
{
    if(argc != 3)
    {
        std::fprintf(stderr, "usage: oracle-cpp json <hex-json>\n");
        return 2;
    }
    bool ok = false;
    const std::string json = decode_hex(argv[2], &ok);
    if(!ok)
    {
        std::fprintf(stderr, "invalid hex subject\n");
        return 2;
    }

    using Handler = c4::yml::extra::ievt::EventHandlerInts<true>;
    c4::yml::Callbacks cb;
    cb.set_error_parse(error_parse_cb);
    cb.set_error_basic(error_basic_cb);
    Handler handler{cb};
    c4::yml::ParseEngine<Handler> parser(&handler);

    std::vector<char> buf(json.begin(), json.end());
    c4::substr src = c4::to_substr(buf);
    if(setjmp(g_err_jmp) != 0)
    {
        if(g_err_is_basic)
            return 3;
        std::printf("err %zu %zu %zu\n", g_err_ymlloc.offset, g_err_ymlloc.line, g_err_ymlloc.col);
        return 0;
    }
    handler.reset(src);
    parser.parse_json_in_place_ev("", src);

    const c4::yml::extra::ievt::Buffers b = handler.get_buffers();
    const size_t arena_used = handler.required_size_arena();
    std::printf("ok\n");
    std::printf("evts %d\n", static_cast<int>(b.evts.len));
    for(int i = 0; i < b.evts.len; ++i)
        std::printf("e %08x\n", static_cast<unsigned>(static_cast<uint32_t>(b.evts.ptr[i])));
    std::printf("src %zu\n", b.src.len);
    std::printf("s ");
    print_hex(reinterpret_cast<const unsigned char *>(b.src.str), b.src.len);
    std::fputc('\n', stdout);
    std::printf("arena %zu\n", arena_used);
    std::printf("a ");
    print_hex(reinterpret_cast<const unsigned char *>(b.arena.str), arena_used);
    std::fputc('\n', stdout);
    return 0;
}

// Canonical tree dump: the parsed tree in a machine-comparable form. One
// line per node, in node-id order, with the node's links, its type bits and
// the six scalar views (key/value scalar, tag and anchor). Each scalar view
// is `-` when unset, else an origin marker (`S` for the source buffer, `A`
// for the tree arena) followed by the hex bytes.
//
//   tree-dump <hex-yaml>
//
// Prints `ok`, the node count and root id, one `n ...` line per node, then
// the used arena bytes and the in-place-modified source. A parse error prints
// the same strict `err <offset> <line> <col>` line as the events mode.
int tree_dump_main(int argc, char **argv)
{
    if(argc != 3)
    {
        std::fprintf(stderr, "usage: oracle-cpp tree-dump <hex-yaml>\n");
        return 2;
    }
    bool ok = false;
    const std::string yaml = decode_hex(argv[2], &ok);
    if(!ok)
    {
        std::fprintf(stderr, "invalid hex subject\n");
        return 2;
    }

    Engine e;
    std::vector<char> buf(yaml.begin(), yaml.end());
    c4::substr src = c4::to_substr(buf);
    if(setjmp(g_err_jmp) != 0)
    {
        if(g_err_is_basic)
            return 3;
        std::printf("err %zu %zu %zu\n", g_err_ymlloc.offset, g_err_ymlloc.line, g_err_ymlloc.col);
        return 0;
    }
    e.engine.parse_in_place_ev("", src);

    const c4::yml::Tree &tree = e.tree;
    const c4::csubstr arena = tree.arena();
    const uintptr_t arena_begin = reinterpret_cast<uintptr_t>(arena.str);
    const uintptr_t arena_end = arena_begin + arena.len;

    // The origin of a scalar view: `A` when it points into the tree arena,
    // `S` when it points into the (in-place) source buffer.
    auto view = [&](c4::csubstr s) -> std::string
    {
        if(s.str == nullptr)
            return "-";
        const uintptr_t p = reinterpret_cast<uintptr_t>(s.str);
        const char origin = (p >= arena_begin && p < arena_end) ? 'A' : 'S';
        std::string out(1, origin);
        out += hex_string(reinterpret_cast<const unsigned char *>(s.str), s.len);
        return out;
    };
    auto link = [](c4::yml::id_type id) -> std::string
    {
        return id == c4::yml::NONE ? std::string("-") : std::to_string(static_cast<size_t>(id));
    };

    std::printf("ok\n");
    std::printf("size %zu\n", static_cast<size_t>(tree.size()));
    std::printf("root %zu\n", static_cast<size_t>(tree.root_id()));
    for(c4::yml::id_type id = 0; id < tree.size(); ++id)
    {
        size_t depth = 0;
        for(c4::yml::id_type p = tree.parent(id); p != c4::yml::NONE; p = tree.parent(p))
            ++depth;
        const uint32_t bits = static_cast<uint32_t>(tree.type(id));
        std::printf("n %zu d=%zu p=%s fc=%s lc=%s ns=%s ps=%s ty=%08x k=%s kt=%s ka=%s v=%s vt=%s va=%s\n",
                    static_cast<size_t>(id),
                    depth,
                    link(tree.parent(id)).c_str(),
                    link(tree.first_child(id)).c_str(),
                    link(tree.last_child(id)).c_str(),
                    link(tree.next_sibling(id)).c_str(),
                    link(tree.prev_sibling(id)).c_str(),
                    bits,
                    tree.has_key(id) ? view(tree.key(id)).c_str() : "-",
                    tree.has_key_tag(id) ? view(tree.key_tag(id)).c_str() : "-",
                    tree.has_key_anchor(id) ? view(tree.key_anchor(id)).c_str() : "-",
                    tree.has_val(id) ? view(tree.val(id)).c_str() : "-",
                    tree.has_val_tag(id) ? view(tree.val_tag(id)).c_str() : "-",
                    tree.has_val_anchor(id) ? view(tree.val_anchor(id)).c_str() : "-");
    }
    std::printf("arena %zu\n", static_cast<size_t>(arena.len));
    std::printf("a ");
    print_hex(reinterpret_cast<const unsigned char *>(arena.str), arena.len);
    std::fputc('\n', stdout);
    std::printf("src %zu\n", static_cast<size_t>(src.len));
    std::printf("s ");
    print_hex(reinterpret_cast<const unsigned char *>(src.str), src.len);
    std::fputc('\n', stdout);
    return 0;
}

// Suite-format events for a batch of inputs: the YAML test-suite comparison
// reference. Reads one hex-encoded YAML per line from <file> and prints
// `=== <index>` followed by the test-suite event text, or `err <offset>
// <line> <col>` when the parse failed.
int suite_events_main(int argc, char **argv)
{
    if(argc != 3)
    {
        std::fprintf(stderr, "usage: oracle-cpp suite-events <hex-inputs-file>\n");
        return 2;
    }
    std::ifstream in(argv[2]);
    if(!in)
    {
        std::fprintf(stderr, "cannot open %s\n", argv[2]);
        return 2;
    }
    using Handler = c4::yml::extra::ievt::EventHandlerInts<true>;
    c4::yml::Callbacks cb;
    cb.set_error_parse(error_parse_cb);
    cb.set_error_basic(error_basic_cb);

    std::string hex;
    std::string out;
    size_t index = 0;
    while(std::getline(in, hex))
    {
        if(!hex.empty() && hex.back() == '\r')
            hex.pop_back();
        // An empty line is an empty source, not a skip: the batch is strictly
        // positional.
        bool ok = false;
        const std::string yaml = decode_hex(hex, &ok);
        if(!ok)
        {
            std::fprintf(stderr, "invalid hex subject on line %zu\n", index + 1);
            return 2;
        }
        // Construct everything before setjmp so a longjmp cannot skip a
        // destructor of an object initialized afterwards.
        std::vector<char> buf(yaml.begin(), yaml.end());
        Handler handler{cb};
        c4::yml::ParseEngine<Handler> parser(&handler);
        c4::substr src = c4::to_substr(buf);
        std::printf("=== %zu\n", index);
        if(setjmp(g_err_jmp) != 0)
        {
            if(g_err_is_basic)
                return 3;
            std::printf("err %zu %zu %zu\n", g_err_ymlloc.offset, g_err_ymlloc.line,
                        g_err_ymlloc.col);
            ++index;
            continue;
        }
        handler.reset(src);
        parser.parse_in_place_ev("", src);
        const c4::yml::extra::ievt::Buffers b = handler.get_buffers();
        out.clear();
        c4::yml::extra::ievt::events_ints_to_testsuite(b.src, c4::to_csubstr(b.arena), b.evts.ptr,
                                                       b.evts.len, &out);
        std::fwrite(out.data(), 1, out.size(), stdout);
        if(!out.empty() && out.back() != '\n')
            std::fputc('\n', stdout);
        ++index;
    }
    return 0;
}

// FNV-1a over an explicitly little-endian, length-delimited event dump. This
// is a parity checksum, not a cryptographic hash; the fixed encoding keeps it
// identical between the C++ oracle and the Rust checkpoint driver.
uint64_t digest_update(uint64_t h, const void *data, size_t len)
{
    const unsigned char *bytes = static_cast<const unsigned char *>(data);
    for(size_t i = 0; i < len; ++i)
    {
        h ^= bytes[i];
        h *= UINT64_C(1099511628211);
    }
    return h;
}

uint64_t digest_u32(uint64_t h, uint32_t v)
{
    for(unsigned i = 0; i < 4; ++i)
    {
        const unsigned char byte = static_cast<unsigned char>((v >> (8 * i)) & 0xffu);
        h = digest_update(h, &byte, 1);
    }
    return h;
}

uint64_t digest_u64(uint64_t h, uint64_t v)
{
    for(unsigned i = 0; i < 8; ++i)
    {
        const unsigned char byte = static_cast<unsigned char>((v >> (8 * i)) & 0xffu);
        h = digest_update(h, &byte, 1);
    }
    return h;
}

template<class Handler>
uint64_t digest_ints(Handler const &handler)
{
    const c4::yml::extra::ievt::Buffers b = handler.get_buffers();
    const size_t arena_used = handler.required_size_arena();
    uint64_t h = UINT64_C(14695981039346656037);
    h = digest_u64(h, static_cast<uint64_t>(b.evts.len));
    for(int i = 0; i < b.evts.len; ++i)
        h = digest_u32(h, static_cast<uint32_t>(b.evts.ptr[i]));
    h = digest_u64(h, static_cast<uint64_t>(b.src.len));
    h = digest_update(h, b.src.str, b.src.len);
    h = digest_u64(h, static_cast<uint64_t>(arena_used));
    h = digest_update(h, b.arena.str, arena_used);
    return h;
}

int bench_ints_main(int argc, char **argv)
{
    if(argc != 4)
    {
        std::fprintf(stderr, "usage: oracle-cpp bench-ints <file> <inner>\n");
        return 2;
    }
    char *end = nullptr;
    const unsigned long long inner = std::strtoull(argv[3], &end, 10);
    if(end == argv[3] || *end != '\0' || inner == 0 || argv[3][0] == '-')
    {
        std::fprintf(stderr, "inner must be a positive decimal integer\n");
        return 2;
    }
    std::ifstream in(argv[2], std::ios::binary);
    if(!in)
    {
        std::fprintf(stderr, "cannot open %s\n", argv[2]);
        return 2;
    }
    std::ostringstream contents;
    contents << in.rdbuf();
    const std::string yaml = contents.str();

    using Handler = c4::yml::extra::ievt::EventHandlerInts<true>;
    c4::yml::Callbacks cb;
    cb.set_error_parse(error_parse_cb);
    cb.set_error_basic(error_basic_cb);
    std::vector<char> buf(yaml.size());
    c4::substr src = c4::to_substr(buf);
    if(setjmp(g_err_jmp) != 0)
    {
        if(g_err_is_basic)
            return 3;
        std::fprintf(stderr, "parse error at %zu:%zu:%zu\n", g_err_ymlloc.offset,
                     g_err_ymlloc.line, g_err_ymlloc.col);
        return 3;
    }

    uint64_t elapsed_ns = 0;
    uint64_t digest = 0;
    // Per-parse times: the median is the robust estimator of the parse cost
    // (the mean is dominated by scheduler interference on shared machines).
    std::vector<uint64_t> per_parse_ns;
    per_parse_ns.reserve(static_cast<size_t>(inner));
    for(unsigned long long i = 0; i < inner; ++i)
    {
        // Parsing filters the source in place. Restoration, digest calculation
        // and handler destruction are deliberately outside the measured region.
        std::memcpy(buf.data(), yaml.data(), yaml.size());
        const auto begin = std::chrono::steady_clock::now();
        Handler handler{cb};
        c4::yml::ParseEngine<Handler> parser(&handler);
        handler.reset(src);
        parser.parse_in_place_ev("", src);
        const auto finish = std::chrono::steady_clock::now();
        const uint64_t this_ns = static_cast<uint64_t>(
            std::chrono::duration_cast<std::chrono::nanoseconds>(finish - begin).count());
        elapsed_ns += this_ns;
        per_parse_ns.push_back(this_ns);
        const uint64_t current = digest_ints(handler);
        if(i != 0 && current != digest)
        {
            std::fprintf(stderr, "non-deterministic event digest at iteration %llu\n", i);
            return 3;
        }
        digest = current;
    }
    std::sort(per_parse_ns.begin(), per_parse_ns.end());
    const uint64_t median_ns = per_parse_ns[per_parse_ns.size() / 2];
    // `ok <digest> <median-ns> <inner> <total-ns>`
    std::printf("ok %016llx %llu %llu %llu\n", static_cast<unsigned long long>(digest),
                static_cast<unsigned long long>(median_ns), inner,
                static_cast<unsigned long long>(elapsed_ns));
    return 0;
}

int filter_main(int argc, char **argv)
{
    if(argc != 6)
    {
        std::fprintf(stderr, "usage: oracle-cpp filter <plain|squoted|dquoted|literal|folded> <indentation> <clip|strip|keep> <hex-subject>\n");
        return 2;
    }
    const std::string style = argv[2];
    const size_t indentation = static_cast<size_t>(std::strtoull(argv[3], nullptr, 10));
    const c4::yml::BlockChomp_e chomp = parse_chomp(argv[4]);
    const std::string hex = argv[5];
    if(hex.size() % 2 != 0)
    {
        std::fprintf(stderr, "hex subject must have even length\n");
        return 2;
    }
    std::string subject;
    subject.reserve(hex.size() / 2);
    for(size_t i = 0; i < hex.size(); i += 2)
    {
        const int hi = hex_nibble(hex[i]);
        const int lo = hex_nibble(hex[i + 1]);
        if(hi < 0 || lo < 0)
        {
            std::fprintf(stderr, "invalid hex subject\n");
            return 2;
        }
        subject.push_back(static_cast<char>((hi << 4) | lo));
    }
    const c4::csubstr src = c4::to_csubstr(subject);

    Engine e;
    const size_t big = subject.size() + 4096;

    if(style == "plain")
    {
        run_srcdst("srcdst", src, big, [&](c4::csubstr s, c4::substr d) { return e.engine.filter_scalar_plain(s, d, indentation); });
        run_srcdst("srcdst0", src, 0, [&](c4::csubstr s, c4::substr d) { return e.engine.filter_scalar_plain(s, d, indentation); });
        run_inplace("inplace", subject, big, [&](c4::substr s, size_t cap) { return e.engine.filter_scalar_plain_in_place(s, cap, indentation); });
        run_inplace("inplace0", subject, subject.size(), [&](c4::substr s, size_t cap) { return e.engine.filter_scalar_plain_in_place(s, cap, indentation); });
    }
    else if(style == "squoted")
    {
        run_srcdst("srcdst", src, big, [&](c4::csubstr s, c4::substr d) { return e.engine.filter_scalar_squoted(s, d); });
        run_srcdst("srcdst0", src, 0, [&](c4::csubstr s, c4::substr d) { return e.engine.filter_scalar_squoted(s, d); });
        run_inplace("inplace", subject, big, [&](c4::substr s, size_t cap) { return e.engine.filter_scalar_squoted_in_place(s, cap); });
        run_inplace("inplace0", subject, subject.size(), [&](c4::substr s, size_t cap) { return e.engine.filter_scalar_squoted_in_place(s, cap); });
    }
    else if(style == "dquoted")
    {
        run_srcdst("srcdst", src, big, [&](c4::csubstr s, c4::substr d) { return e.engine.filter_scalar_dquoted(s, d); });
        run_srcdst("srcdst0", src, 0, [&](c4::csubstr s, c4::substr d) { return e.engine.filter_scalar_dquoted(s, d); });
        run_mid("mid", subject, big, [&](c4::substr s, size_t cap) { return e.engine.filter_scalar_dquoted_in_place(s, cap); });
        run_mid("mid0", subject, subject.size(), [&](c4::substr s, size_t cap) { return e.engine.filter_scalar_dquoted_in_place(s, cap); });
    }
    else if(style == "literal" || style == "folded")
    {
        const bool literal = style == "literal";
        auto srcdst_fn = [&](c4::csubstr s, c4::substr d) {
            return literal ? e.engine.filter_scalar_block_literal(s, d, indentation, chomp)
                           : e.engine.filter_scalar_block_folded(s, d, indentation, chomp);
        };
        auto inplace_fn = [&](c4::substr s, size_t cap) {
            return literal ? e.engine.filter_scalar_block_literal_in_place(s, cap, indentation, chomp)
                           : e.engine.filter_scalar_block_folded_in_place(s, cap, indentation, chomp);
        };
        run_srcdst("srcdst", src, big, srcdst_fn);
        run_srcdst("srcdst0", src, 0, srcdst_fn);
        run_inplace("inplace", subject, big, inplace_fn);
        run_inplace("inplace0", subject, subject.size(), inplace_fn);
    }
    else
    {
        std::fprintf(stderr, "unknown style %s\n", style.c_str());
        return 2;
    }
    return 0;
}

} // namespace

int main(int argc, char **argv)
{
    if(argc >= 2 && std::string(argv[1]) == "filter")
        return filter_main(argc, argv);

    if(argc >= 2 && std::string(argv[1]) == "events")
        return events_main(argc, argv);

    if(argc >= 2 && std::string(argv[1]) == "json")
        return json_main(argc, argv);

    if(argc >= 2 && std::string(argv[1]) == "tree-dump")
        return tree_dump_main(argc, argv);

    if(argc >= 2 && std::string(argv[1]) == "bench-ints")
        return bench_ints_main(argc, argv);

    if(argc >= 2 && std::string(argv[1]) == "suite-events")
        return suite_events_main(argc, argv);

    if(argc != 3 || std::string(argv[1]) != "emit")
    {
        std::fprintf(stderr, "usage: oracle-cpp emit <file.yaml>\n       oracle-cpp filter <style> <indentation> <chomp> <hex-subject>\n       oracle-cpp events [default|unfiltered|resolve|resolve-all] <hex-yaml>\n       oracle-cpp json <hex-json>\n       oracle-cpp tree-dump <hex-yaml>\n       oracle-cpp suite-events <hex-inputs-file>\n       oracle-cpp bench-ints <file> <inner>\n");
        return 2;
    }
    std::ifstream in(argv[2], std::ios::binary);
    if(!in)
    {
        std::fprintf(stderr, "cannot open %s\n", argv[2]);
        return 2;
    }
    std::ostringstream buf;
    buf << in.rdbuf();
    const std::string yaml = buf.str();

    c4::yml::Tree tree = c4::yml::parse_in_arena(c4::to_csubstr(yaml));
    const std::string out = c4::yml::emitrs_yaml<std::string>(tree);
    std::fwrite(out.data(), 1, out.size(), stdout);
    std::fprintf(stderr, "oracle-cpp: %zu nodes\n", static_cast<size_t>(tree.size()));
    return 0;
}
