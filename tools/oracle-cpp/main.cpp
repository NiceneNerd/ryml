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
//   json-required <hex-json>
//       As `json`, but with empty non-resizing event/arena buffers. Prints
//       only the required buffer sizes after a successful single parse.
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
//   events-required [default|unfiltered|resolve|resolve-all] <hex-yaml>
//       As `events`, but with empty non-resizing event/arena buffers. Prints
//       only the required buffer sizes after a successful single parse.
//
//   bench-ints <file> <inner>
//       Phase 2 parser checkpoint. Restores the file bytes before each of
//       `inner` fresh, resizing integer-event parses, but leaves restoration
//       and digest calculation outside the accumulated steady-clock time.
//       Prints `ok <digest> <median-ns> <inner> <total-ns>`; the digest covers
//       the event slots, modified source and used arena from every parse, and
//       the median is the per-parse median (robust against interference).
//
//   bench-tree <variant> <file> <inner>
//       Phase 3 tree checkpoint, paired with `microbench tree-bench`. Variants:
//         parse-fresh    fresh Tree per iteration, capacity estimate disabled
//         parse-reserve  fresh Tree per iteration, estimate_from_source enabled
//         parse-reuse    one Tree reused across iterations (clear outside timing)
//         emit-size      parse once, time only an emission sizing pass
//         emit-buffer    parse once, time emission into a reusable buffer
//         emit-fixed     parse once, time emission into a fixed buffer restored
//                        outside timing
//       Prints `ok <digest> <median-ns> <inner> <total-ns>`. The digest covers
//       the node links/type/key/val spans, the parsed source bytes, the tree
//       arena bytes, and the emitted bytes where applicable. Digesting and any
//       source/buffer restoration stay outside the timed regions.
//
//   tree-dump <hex-yaml>
//       Phase 3 canonical tree dump. Parses the subject into a tree and
//       prints one line per node with its links, type bits and the key/value
//       scalar, tag and anchor views, each marked with its origin (source or
//       arena) and hex bytes.
//   tree-mutate <mutate|duplicate>
//       Stage-by-stage hierarchy edit differential, including id reuse/reorder.
//   tree-merge <map|seq|style|convert|tags>
//       Cross-tree merge differential; scalar origins are normalized away
//       because C++ is shallow while the owning Rust tree deep-copies.
//   tree-build <build|retag>
//       D21 content-mutator differential: build a tree from scratch with
//       to_map/append_child/set_key/set_val/tags/anchors/refs/change_type/
//       set_type_flags/to_seq/to_val/to_keyval, or rework a parsed tree.
//       Strings go through serialize_to_arena, matching the Rust setters.
//   scalar-read <type> <hex-scalar>
//       Typed scalar conversion; prints `ok <bits>` or `err`. Integer bits are
//       zero-extended from the unsigned same-width representation; float bits
//       are the exact IEEE representation. C++ char is one raw byte.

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
#include <type_traits>
#include <vector>

namespace {

std::jmp_buf g_err_jmp;
bool g_had_err = false;
bool g_err_is_basic = false;
c4::yml::Location g_err_ymlloc; // captured for the events mode's strict error line
std::string g_err_msg;
bool g_err_has_node = false;
size_t g_err_node = 0;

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
    g_err_has_node = false;
    g_err_msg.assign(msg.str, msg.len);
    std::fprintf(stderr, "oracle internal error: %.*s\n", static_cast<int>(msg.len), msg.str);
    std::longjmp(g_err_jmp, 1);
}

void error_visit_cb(c4::csubstr msg, c4::yml::ErrorDataVisit const &errdata, void * /*user*/)
{
    g_had_err = true;
    g_err_is_basic = true;
    g_err_has_node = true;
    g_err_node = static_cast<size_t>(errdata.node);
    g_err_msg.assign(msg.str, msg.len);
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
        cb.set_error_visit(error_visit_cb);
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

// Measure the event and arena buffers required by a single YAML parse.
int events_required_main(int argc, char **argv)
{
    if(argc != 3 && argc != 4)
    {
        std::fprintf(stderr, "usage: oracle-cpp events-required [default|unfiltered|resolve|resolve-all] <hex-yaml>\n");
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

    using Handler = c4::yml::extra::ievt::EventHandlerInts<false>;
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
            return 3;
        std::printf("err %zu %zu %zu\n", g_err_ymlloc.offset, g_err_ymlloc.line, g_err_ymlloc.col);
        return 0;
    }
    handler.reset(src, c4::substr{}, c4::yml::extra::ievt::evtbuf{});
    parser.parse_in_place_ev("", src);

    std::printf("ok\nrequired-events %zu\nrequired-arena %zu\n",
                static_cast<size_t>(handler.required_size_events()), handler.required_size_arena());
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

// Measure the event and arena buffers required by a single JSON parse.
int json_required_main(int argc, char **argv)
{
    if(argc != 3)
    {
        std::fprintf(stderr, "usage: oracle-cpp json-required <hex-json>\n");
        return 2;
    }
    bool ok = false;
    const std::string json = decode_hex(argv[2], &ok);
    if(!ok)
    {
        std::fprintf(stderr, "invalid hex subject\n");
        return 2;
    }

    using Handler = c4::yml::extra::ievt::EventHandlerInts<false>;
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
    handler.reset(src, c4::substr{}, c4::yml::extra::ievt::evtbuf{});
    parser.parse_json_in_place_ev("", src);

    std::printf("ok\nrequired-events %zu\nrequired-arena %zu\n",
                static_cast<size_t>(handler.required_size_events()), handler.required_size_arena());
    return 0;
}

template<class T>
void print_scalar_read(c4::csubstr s)
{
    T value = T(0);
    if(!c4::yml::scalar_deserialize(s, &value))
    {
        std::printf("err\n");
        return;
    }
    if constexpr(std::is_floating_point<T>::value)
    {
        if constexpr(sizeof(T) == 4)
        {
            uint32_t bits = 0;
            std::memcpy(&bits, &value, sizeof(bits));
            std::printf("ok %llx\n", static_cast<unsigned long long>(bits));
        }
        else
        {
            uint64_t bits = 0;
            std::memcpy(&bits, &value, sizeof(bits));
            std::printf("ok %llx\n", static_cast<unsigned long long>(bits));
        }
    }
    else
    {
        using U = typename std::make_unsigned<T>::type;
        std::printf("ok %llx\n", static_cast<unsigned long long>(static_cast<U>(value)));
    }
}

template<class T>
int scalar_write_bits(const std::string &bytes)
{
    if(bytes.size() != sizeof(T))
        return 2;
    T value;
    std::memcpy(&value, bytes.data(), sizeof(T));
    char buf[256];
    const size_t len = c4::yml::scalar_serialize(c4::substr(buf, sizeof(buf)), value);
    std::printf("ok %zu ", len);
    print_hex(reinterpret_cast<const unsigned char *>(buf), len);
    std::fputc('\n', stdout);
    return 0;
}

int scalar_write_main(int argc, char **argv)
{
    if(argc != 4)
    {
        std::fprintf(stderr, "usage: oracle-cpp scalar-write <type> <hex-bits>\n");
        return 2;
    }
    bool ok = false;
    const std::string bytes = decode_hex(argv[3], &ok);
    if(!ok)
        return 2;
    const std::string type = argv[2];
    if(type == "bool") return scalar_write_bits<bool>(bytes);
    if(type == "char") return scalar_write_bits<char>(bytes);
    if(type == "i8") return scalar_write_bits<int8_t>(bytes);
    if(type == "i16") return scalar_write_bits<int16_t>(bytes);
    if(type == "i32") return scalar_write_bits<int32_t>(bytes);
    if(type == "i64") return scalar_write_bits<int64_t>(bytes);
    if(type == "u8") return scalar_write_bits<uint8_t>(bytes);
    if(type == "u16") return scalar_write_bits<uint16_t>(bytes);
    if(type == "u32") return scalar_write_bits<uint32_t>(bytes);
    if(type == "u64") return scalar_write_bits<uint64_t>(bytes);
    if(type == "f32") return scalar_write_bits<float>(bytes);
    if(type == "f64") return scalar_write_bits<double>(bytes);
    return 2;
}

int scalar_read_main(int argc, char **argv)
{
    if(argc != 4)
    {
        std::fprintf(stderr, "usage: oracle-cpp scalar-read <type> <hex-scalar>\n");
        return 2;
    }
    bool ok = false;
    const std::string bytes = decode_hex(argv[3], &ok);
    if(!ok)
    {
        std::fprintf(stderr, "invalid hex scalar\n");
        return 2;
    }
    const c4::csubstr s(bytes.data(), bytes.size());
    const std::string type = argv[2];
    if(type == "bool")
    {
        bool value = false;
        ok = c4::yml::scalar_deserialize(s, &value);
        std::printf(ok ? "ok %u\n" : "err\n", static_cast<unsigned>(value));
    }
    else if(type == "char")
    {
        char value = 0;
        ok = c4::yml::scalar_deserialize(s, &value);
        if(ok)
            std::printf("ok %llx\n", static_cast<unsigned long long>(static_cast<unsigned char>(value)));
        else
            std::printf("err\n");
    }
    else if(type == "i8") print_scalar_read<int8_t>(s);
    else if(type == "i16") print_scalar_read<int16_t>(s);
    else if(type == "i32") print_scalar_read<int32_t>(s);
    else if(type == "i64") print_scalar_read<int64_t>(s);
    else if(type == "u8") print_scalar_read<uint8_t>(s);
    else if(type == "u16") print_scalar_read<uint16_t>(s);
    else if(type == "u32") print_scalar_read<uint32_t>(s);
    else if(type == "u64") print_scalar_read<uint64_t>(s);
    else if(type == "f32") print_scalar_read<float>(s);
    else if(type == "f64") print_scalar_read<double>(s);
    else
    {
        std::fprintf(stderr, "unknown scalar type: %s\n", type.c_str());
        return 2;
    }
    return 0;
}

std::string tree_view(const c4::yml::Tree &tree, c4::csubstr s, bool mark_origin = true)
{
    if(s.str == nullptr)
        return "-";
    const c4::csubstr arena = tree.arena();
    const uintptr_t arena_begin = reinterpret_cast<uintptr_t>(arena.str);
    const uintptr_t arena_end = arena_begin + arena.len;
    const uintptr_t p = reinterpret_cast<uintptr_t>(s.str);
    const char origin = (p >= arena_begin && p < arena_end) ? 'A' : 'S';
    std::string out;
    if(mark_origin)
        out.push_back(origin);
    out += hex_string(reinterpret_cast<const unsigned char *>(s.str), s.len);
    return out;
}

std::string tree_link(c4::yml::id_type id)
{
    return id == c4::yml::NONE ? std::string("-") : std::to_string(static_cast<size_t>(id));
}

void print_tree_node_impl(const c4::yml::Tree &tree, c4::yml::id_type id, bool mark_origin)
{
    size_t depth = 0;
    for(c4::yml::id_type p = tree.parent(id); p != c4::yml::NONE; p = tree.parent(p))
        ++depth;
    const uint32_t bits = static_cast<uint32_t>(tree.type(id));
    std::printf("n %zu d=%zu p=%s fc=%s lc=%s ns=%s ps=%s ty=%08x k=%s kt=%s ka=%s v=%s vt=%s va=%s\n",
                static_cast<size_t>(id), depth,
                tree_link(tree.parent(id)).c_str(),
                tree_link(tree.first_child(id)).c_str(),
                tree_link(tree.last_child(id)).c_str(),
                tree_link(tree.next_sibling(id)).c_str(),
                tree_link(tree.prev_sibling(id)).c_str(), bits,
                tree.has_key(id) ? tree_view(tree, tree.key(id), mark_origin).c_str() : "-",
                tree.has_key_tag(id) ? tree_view(tree, tree.key_tag(id), mark_origin).c_str() : "-",
                tree.has_key_anchor(id) ? tree_view(tree, tree.key_anchor(id), mark_origin).c_str() : "-",
                tree.has_val(id) ? tree_view(tree, tree.val(id), mark_origin).c_str() : "-",
                tree.has_val_tag(id) ? tree_view(tree, tree.val_tag(id), mark_origin).c_str() : "-",
                tree.has_val_anchor(id) ? tree_view(tree, tree.val_anchor(id), mark_origin).c_str() : "-");
}

void print_tree_node(const c4::yml::Tree &tree, c4::yml::id_type id)
{
    print_tree_node_impl(tree, id, true);
}

void print_live_node(const c4::yml::Tree &tree, c4::yml::id_type id, bool mark_origin = true)
{
    print_tree_node_impl(tree, id, mark_origin);
    for(c4::yml::id_type ch = tree.first_child(id); ch != c4::yml::NONE; ch = tree.next_sibling(ch))
        print_live_node(tree, ch, mark_origin);
}

void print_live_tree(const char *stage, const c4::yml::Tree &tree, bool mark_origin = true)
{
    std::printf("=== %s\nsize %zu\nroot %zu\n", stage, static_cast<size_t>(tree.size()),
                static_cast<size_t>(tree.root_id()));
    print_live_node(tree, tree.root_id(), mark_origin);
}

void print_tree_storage(const c4::yml::Tree &tree, c4::csubstr src)
{
    const c4::csubstr arena = tree.arena();
    std::printf("arena %zu\na ", static_cast<size_t>(arena.len));
    print_hex(reinterpret_cast<const unsigned char *>(arena.str), arena.len);
    std::printf("\nsrc %zu\ns ", static_cast<size_t>(src.len));
    print_hex(reinterpret_cast<const unsigned char *>(src.str), src.len);
    std::fputc('\n', stdout);
}

// Canonical tree dump: one line per node in id order, then arena and source.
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
    std::printf("ok\nsize %zu\nroot %zu\n", static_cast<size_t>(e.tree.size()),
                static_cast<size_t>(e.tree.root_id()));
    const auto directives = e.tree.tag_directives();
    std::printf("tags %zu\n", static_cast<size_t>(directives.size()));
    for(const auto &directive : directives)
    {
        std::printf("td %s %s %s\n", tree_view(e.tree, directive.handle).c_str(),
                    tree_view(e.tree, directive.prefix).c_str(),
                    tree_link(directive.doc_id).c_str());
    }
    for(c4::yml::id_type id = 0; id < e.tree.size(); ++id)
        print_tree_node(e.tree, id);
    print_tree_storage(e.tree, src);
    return 0;
}

// Operation-level differential for hierarchy edits. Every stage is a live
// preorder dump, so freed slots do not hide live nodes behind id holes.
int tree_mutate_main(int argc, char **argv)
{
    if(argc != 3)
    {
        std::fprintf(stderr, "usage: oracle-cpp tree-mutate <mutate|duplicate>\n");
        return 2;
    }
    const std::string which = argv[2];
    const char *yaml = which == "mutate" ? "[a, [b, c], d]\n"
                     : which == "duplicate" ? "src: [x, {b: y}]\ndst: []\n"
                     : nullptr;
    if(yaml == nullptr)
    {
        std::fprintf(stderr, "unknown mutation case: %s\n", which.c_str());
        return 2;
    }
    Engine e;
    std::vector<char> buf(yaml, yaml + std::strlen(yaml));
    c4::substr src = c4::to_substr(buf);
    if(setjmp(g_err_jmp) != 0)
    {
        if(g_err_is_basic)
            return 3;
        std::printf("err %zu %zu %zu\n", g_err_ymlloc.offset, g_err_ymlloc.line, g_err_ymlloc.col);
        return 0;
    }
    e.engine.parse_in_place_ev("", src);
    c4::yml::Tree &t = e.tree;
    print_live_tree("initial", t);
    if(which == "mutate")
    {
        const auto inserted = t.insert_child(2, c4::yml::NONE);
        std::printf("ret insert %zu\n", static_cast<size_t>(inserted));
        print_live_tree("insert", t);
        t.move(5, 1);
        print_live_tree("move-after", t);
        t.move(4, 0, 5);
        print_live_tree("move-to", t);
        t.remove(2);
        print_live_tree("remove", t);
        const auto appended = t.append_child(0);
        std::printf("ret append %zu\n", static_cast<size_t>(appended));
        t.reorder();
        print_live_tree("reorder", t);
        const auto reused = t.append_child(0);
        std::printf("ret reused %zu\n", static_cast<size_t>(reused));
        print_live_tree("reuse", t);
    }
    else
    {
        const auto children = t.duplicate_children(1, 5, c4::yml::NONE);
        std::printf("ret children %zu\n", static_cast<size_t>(children));
        print_live_tree("children", t);
        const auto copy = t.duplicate(1, 0, 5);
        std::printf("ret duplicate %zu\n", static_cast<size_t>(copy));
        print_live_tree("duplicate", t);
        t.remove(1);
        const auto inserted = t.insert_child(0, c4::yml::NONE);
        std::printf("ret insert %zu\n", static_cast<size_t>(inserted));
        print_live_tree("remove-insert", t);
        t.reorder();
        print_live_tree("reorder", t);
    }
    print_tree_storage(t, src);
    return 0;
}

// D21 content-mutator differential: build a tree from scratch and rework a
// parsed tree, mirroring downstream mutator usage (set_key/set_val/tags/
// anchors/refs, change_type, set_type_flags, to_*). Every string is copied
// into the arena first, exactly like the Rust port's fallible setters.
int tree_build_main(int argc, char **argv)
{
    if(argc != 3)
    {
        std::fprintf(stderr, "usage: oracle-cpp tree-build <build|retag>\n");
        return 2;
    }
    const std::string which = argv[2];
    if(which != "build" && which != "retag")
    {
        std::fprintf(stderr, "unknown build case: %s\n", which.c_str());
        return 2;
    }
    Engine e;
    if(setjmp(g_err_jmp) != 0)
    {
        if(g_err_is_basic)
            return 3;
        std::printf("err %zu %zu %zu\n", g_err_ymlloc.offset, g_err_ymlloc.line, g_err_ymlloc.col);
        return 0;
    }
    if(which == "build")
    {
        c4::yml::Tree t(e.cb);
        print_live_tree("initial", t);
        t.to_map(t.root_id());
        print_live_tree("to-map", t);
        const auto a = t.append_child(t.root_id());
        t.set_key(a, c4::yml::serialize_to_arena(&t, c4::to_csubstr("a")));
        t.set_val(a, c4::yml::serialize_to_arena(&t, c4::to_csubstr("1")));
        print_live_tree("kv", t);
        const auto b = t.append_child(t.root_id());
        t.set_key(b, c4::yml::serialize_to_arena(&t, c4::to_csubstr("b")));
        std::printf("ret change %d\n", static_cast<int>(t.change_type(b, c4::yml::SEQ | c4::yml::FLOW_SL)));
        const auto c = t.append_child(b);
        t.set_val(c, c4::yml::serialize_to_arena(&t, c4::to_csubstr("x")));
        t.set_val_tag(c, c4::yml::serialize_to_arena(&t, c4::to_csubstr("!str")));
        t._add_flags(c, c4::yml::VAL_DQUO);
        const auto d = t.append_child(b);
        t.set_val(d, c4::yml::serialize_to_arena(&t, c4::to_csubstr("y")));
        print_live_tree("seq", t);
        std::printf("ret change2 %d\n", static_cast<int>(t.change_type(b, c4::yml::MAP)));
        print_live_tree("unseq", t);
        const auto g = t.append_child(t.root_id());
        t.set_key(g, c4::yml::serialize_to_arena(&t, c4::to_csubstr("g")));
        std::printf("ret change3 %d\n", static_cast<int>(t.change_type(g, c4::yml::SEQ | c4::yml::FLOW_SL)));
        const auto h = t.append_child(g);
        t.to_val(h, c4::yml::serialize_to_arena(&t, c4::to_csubstr("v")));
        const auto j = t.append_child(g);
        t.to_seq(j);
        const auto k = t.append_child(j);
        t.set_val(k, c4::yml::serialize_to_arena(&t, c4::to_csubstr("w")));
        const auto i = t.append_child(t.root_id());
        // Serialize into named locals so the arena order (key, then val) is
        // deterministic regardless of the compiler's argument evaluation.
        const c4::csubstr kstr = c4::yml::serialize_to_arena(&t, c4::to_csubstr("k"));
        const c4::csubstr vstr = c4::yml::serialize_to_arena(&t, c4::to_csubstr("v2"));
        t.to_keyval(i, kstr, vstr);
        t.set_key_tag(i, c4::yml::serialize_to_arena(&t, c4::to_csubstr("!kt")));
        t._rem_flags(i, c4::yml::KEY_STYLE);
        t._add_flags(i, c4::yml::KEY_SQUO);
        t._rem_flags(i, c4::yml::VAL_STYLE);
        t._add_flags(i, c4::yml::VAL_SQUO);
        t._rem_flags(g, c4::yml::CONTAINER_STYLE);
        t._add_flags(g, c4::yml::BLOCK);
        const auto an = t.append_child(t.root_id());
        t.set_key(an, c4::yml::serialize_to_arena(&t, c4::to_csubstr("an")));
        t.set_val_anchor(an, c4::yml::serialize_to_arena(&t, c4::to_csubstr("&anch")));
        const auto rf = t.append_child(t.root_id());
        t.set_key(rf, c4::yml::serialize_to_arena(&t, c4::to_csubstr("rf")));
        t.set_val_ref(rf, c4::yml::serialize_to_arena(&t, c4::to_csubstr("*anch")));
        print_live_tree("built", t);
        t.rem_val_anchor(an);
        t.rem_val_ref(rf);
        print_live_tree("rem", t);
        print_tree_storage(t, c4::csubstr());
        return 0;
    }
    // retag: rework a parsed tree.
    const char *yaml = "a: &x !!str old\nb: *x\nc: [1, 2]\n";
    std::vector<char> buf(yaml, yaml + std::strlen(yaml));
    c4::substr src = c4::to_substr(buf);
    e.engine.parse_in_place_ev("", src);
    c4::yml::Tree &t = e.tree;
    print_live_tree("initial", t);
    const auto ra = t.find_child(t.root_id(), c4::to_csubstr("a"));
    t.set_val(ra, c4::yml::serialize_to_arena(&t, c4::to_csubstr("new")));
    t.set_val_tag(ra, c4::yml::serialize_to_arena(&t, c4::to_csubstr("!t")));
    t.set_key_tag(ra, c4::yml::serialize_to_arena(&t, c4::to_csubstr("!kt")));
    t._add_flags(ra, c4::yml::KEY_DQUO);
    print_live_tree("a", t);
    const auto rb = t.find_child(t.root_id(), c4::to_csubstr("b"));
    t.set_val_ref(rb, c4::yml::serialize_to_arena(&t, c4::to_csubstr("*x")));
    print_live_tree("b-ref-same", t);
    t.set_val_ref(rb, c4::yml::serialize_to_arena(&t, c4::to_csubstr("*zz")));
    print_live_tree("b-ref-new", t);
    const auto rc = t.find_child(t.root_id(), c4::to_csubstr("c"));
    std::printf("ret change %d\n", static_cast<int>(t.change_type(rc, c4::yml::MAP | c4::yml::FLOW_SL)));
    print_live_tree("c", t);
    std::printf("ret change-val %d\n", static_cast<int>(t.change_type(rc, c4::yml::VAL)));
    t.set_val(rc, c4::yml::serialize_to_arena(&t, c4::to_csubstr("v")));
    print_live_tree("c-toval", t);
    print_tree_storage(t, src);
    return 0;
}

// Cross-tree merge differential. Origin markers are omitted because C++
// retains foreign csubstr views while the owning Rust tree deep-copies them.
int tree_merge_main(int argc, char **argv)
{
    if(argc != 3)
    {
        std::fprintf(stderr, "usage: oracle-cpp tree-merge <map|seq|style|convert|tags>\n");
        return 2;
    }
    const std::string which = argv[2];
    const char *dst_yaml = nullptr;
    const char *src_yaml = nullptr;
    if(which == "map")
    {
        dst_yaml = "{a: 1, b: {x: 0}, keep: old}\n";
        src_yaml = "{a: 2, b: {y: 3}, new: [4, 5]}\n";
    }
    else if(which == "seq")
    {
        dst_yaml = "[0, {a: 1}]\n";
        src_yaml = "[2, 3]\n";
    }
    else if(which == "style")
    {
        dst_yaml = "a: b\n";
        src_yaml = "'a': 'c'\n";
    }
    else if(which == "convert")
    {
        dst_yaml = "{a: {k: v}, b: 1}\n";
        src_yaml = "{a: [1, 2]}\n";
    }
    else if(which == "tags")
    {
        dst_yaml = "{a: old, seq: [old]}\n";
        src_yaml = "!!map {a: &x !!str new, seq: &s [!!str x]}\n";
    }
    else
    {
        std::fprintf(stderr, "unknown merge case: %s\n", which.c_str());
        return 2;
    }
    Engine dst;
    Engine src;
    std::vector<char> dst_buf(dst_yaml, dst_yaml + std::strlen(dst_yaml));
    std::vector<char> src_buf(src_yaml, src_yaml + std::strlen(src_yaml));
    if(setjmp(g_err_jmp) != 0)
    {
        if(g_err_is_basic)
            return 3;
        std::printf("err %zu %zu %zu\n", g_err_ymlloc.offset, g_err_ymlloc.line, g_err_ymlloc.col);
        return 0;
    }
    dst.engine.parse_in_place_ev("", c4::to_substr(dst_buf));
    src.engine.parse_in_place_ev("", c4::to_substr(src_buf));
    dst.tree.merge_with(&src.tree);
    print_live_tree("merged", dst.tree, false);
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

//-----------------------------------------------------------------------------
// tree benchmark (paired with `microbench tree-bench`)
//-----------------------------------------------------------------------------

// The same error callbacks as Engine, so a failed parse/emit longjmps to the
// command's setjmp instead of aborting the process.
c4::yml::Callbacks bench_callbacks()
{
    c4::yml::Callbacks cb;
    cb.set_error_parse(error_parse_cb);
    cb.set_error_basic(error_basic_cb);
    cb.set_error_visit(error_visit_cb);
    return cb;
}

// Digest one scalar view the way the Rust `bench_tree_digest` does: absence
// hashes as a zero marker; presence hashes (start, len) into the source copy
// or the arena extras. C++ keeps both in one arena ([source copy][extras]),
// while Rust keeps them in separate buffers, so split at `source_len` and
// rebase arena spans at the start of the extras.
bool digest_bench_scalar(c4::csubstr s, size_t source_len, uintptr_t arena_begin,
                         uintptr_t arena_end, uint64_t *h)
{
    if(s.str == nullptr)
    {
        *h = digest_u32(*h, 0);
        return true;
    }
    const uintptr_t p = reinterpret_cast<uintptr_t>(s.str);
    const uintptr_t source_end = arena_begin + source_len;
    uint32_t start;
    // `source_end` is shared by the end of the source copy and the start of the
    // arena extras. A non-empty view there can only be in the extras; an empty
    // view there is the source's end-of-file scalar (the parser never allocates
    // a zero-length arena span), so keep it on the source side.
    if(source_len && p >= arena_begin && p < source_end)
        start = static_cast<uint32_t>(p - arena_begin);
    else if(p == source_end && s.len == 0)
        start = static_cast<uint32_t>(source_len);
    else if(p >= source_end && p <= arena_end)
        start = static_cast<uint32_t>(p - source_end);
    else
        return false;
    *h = digest_u32(*h, 1);
    *h = digest_u32(*h, start);
    *h = digest_u32(*h, static_cast<uint32_t>(s.len));
    return true;
}

// FNV-1a over a deterministic tree/node representation plus the source,
// arena and emitted bytes. Mirrors `bench_tree_digest` in
// tools/microbench/src/main.rs so the two sides can be compared.
bool digest_bench_tree(c4::yml::Tree const &tree, size_t source_len,
                       c4::csubstr emitted, uint64_t *out)
{
    const c4::csubstr arena = tree.arena();
    if(arena.len < source_len)
        return false;
    const uintptr_t arena_begin = reinterpret_cast<uintptr_t>(arena.str);
    const uintptr_t arena_end = arena_begin + arena.len;

    uint64_t h = UINT64_C(14695981039346656037);
    h = digest_u64(h, static_cast<uint64_t>(tree.size()));

    std::vector<c4::yml::id_type> stack;
    stack.reserve(64);
    if(tree.size() != 0)
        stack.push_back(tree.root_id());
    std::vector<c4::yml::id_type> children;
    while(!stack.empty())
    {
        const c4::yml::id_type id = stack.back();
        stack.pop_back();
        const c4::yml::NodeData *nd = tree.get(id);
        if(nd == nullptr)
            return false;
        h = digest_u32(h, static_cast<uint32_t>(id));
        h = digest_u32(h,
                       static_cast<uint32_t>(static_cast<c4::yml::type_bits>(nd->m_type)));
        const c4::yml::id_type links[3] = {nd->m_parent, nd->m_first_child, nd->m_last_child};
        for(const c4::yml::id_type link : links)
            h = digest_u32(h, link == c4::yml::NONE ? UINT32_MAX
                                                    : static_cast<uint32_t>(link));
        if(!digest_bench_scalar(nd->m_key.scalar, source_len, arena_begin, arena_end, &h))
            return false;
        if(!digest_bench_scalar(nd->m_val.scalar, source_len, arena_begin, arena_end, &h))
            return false;
        children.clear();
        for(c4::yml::id_type c = nd->m_first_child; c != c4::yml::NONE; c = tree.next_sibling(c))
            children.push_back(c);
        for(auto it = children.rbegin(); it != children.rend(); ++it)
            stack.push_back(*it);
    }

    const size_t extra_len = arena.len - source_len;
    h = digest_u64(h, static_cast<uint64_t>(source_len));
    if(source_len != 0)
        h = digest_update(h, arena.str, source_len);
    h = digest_u64(h, static_cast<uint64_t>(extra_len));
    if(extra_len != 0)
        h = digest_update(h, arena.str + source_len, extra_len);
    h = digest_u64(h, static_cast<uint64_t>(emitted.len));
    if(emitted.len != 0)
        h = digest_update(h, emitted.str, emitted.len);
    *out = h;
    return true;
}

bool is_tree_bench_variant(const std::string &variant)
{
    return variant == "parse-fresh" || variant == "parse-reserve" || variant == "parse-reuse"
        || variant == "emit-size" || variant == "emit-buffer" || variant == "emit-fixed";
}

int bench_tree_main(int argc, char **argv)
{
    if(argc != 5)
    {
        std::fprintf(stderr,
                     "usage: oracle-cpp bench-tree "
                     "<parse-fresh|parse-reserve|parse-reuse|emit-size|emit-buffer|emit-fixed> "
                     "<file> <inner>\n");
        return 2;
    }
    const std::string variant = argv[2];
    if(!is_tree_bench_variant(variant))
    {
        std::fprintf(stderr, "unknown tree benchmark variant: %s\n", argv[2]);
        return 2;
    }
    char *end = nullptr;
    const unsigned long long inner = std::strtoull(argv[4], &end, 10);
    if(end == argv[4] || *end != '\0' || inner == 0 || argv[4][0] == '-')
    {
        std::fprintf(stderr, "inner must be a positive decimal integer\n");
        return 2;
    }
    std::ifstream in(argv[3], std::ios::binary);
    if(!in)
    {
        std::fprintf(stderr, "cannot open %s\n", argv[3]);
        return 2;
    }
    std::ostringstream contents;
    contents << in.rdbuf();
    const std::string yaml = contents.str();

    const std::string filename_str = argv[3];
    const c4::csubstr filename = c4::to_csubstr(filename_str);
    const c4::csubstr src = c4::to_csubstr(yaml);
    const c4::yml::Callbacks cb = bench_callbacks();

    if(setjmp(g_err_jmp) != 0)
    {
        if(!g_err_is_basic)
            std::fprintf(stderr, "parse/emit error at %zu:%zu:%zu\n", g_err_ymlloc.offset,
                         g_err_ymlloc.line, g_err_ymlloc.col);
        return 3;
    }

    std::vector<uint64_t> per_iter_ns;
    per_iter_ns.reserve(static_cast<size_t>(inner));
    uint64_t elapsed_ns = 0;
    uint64_t digest = 0;

    const auto record = [&](uint64_t this_ns, uint64_t current) -> bool {
        elapsed_ns += this_ns;
        per_iter_ns.push_back(this_ns);
        if(per_iter_ns.size() != 1 && current != digest)
        {
            std::fprintf(stderr, "non-deterministic tree digest at iteration %zu\n",
                         per_iter_ns.size());
            return false;
        }
        digest = current;
        return true;
    };

    if(variant == "parse-fresh" || variant == "parse-reserve")
    {
        // Mirrors bm_parse's arena variants, but note the pinned ParserOptions
        // estimates capacity from the source by default: disable it for
        // parse-fresh and enable it for parse-reserve so the pair is
        // distinguishable. bm_parse instead pauses timing and reserves
        // (3 * estimate_tree_capacity(src)) >> 1 with resident callbacks.
        const c4::yml::ParserOptions opts =
            c4::yml::ParserOptions().estimate_capacity(variant == "parse-reserve");
        for(unsigned long long i = 0; i < inner; ++i)
        {
            const auto begin = std::chrono::steady_clock::now();
            c4::yml::Tree tree(cb);
            c4::yml::parse_in_arena(filename, src, &tree, opts);
            const auto finish = std::chrono::steady_clock::now();
            const uint64_t this_ns = static_cast<uint64_t>(
                std::chrono::duration_cast<std::chrono::nanoseconds>(finish - begin).count());
            uint64_t current = 0;
            if(!digest_bench_tree(tree, yaml.size(), c4::csubstr{}, &current))
            {
                std::fprintf(stderr, "could not digest the parsed tree\n");
                return 3;
            }
            if(!record(this_ns, current))
                return 3;
        }
    }
    else if(variant == "parse-reuse")
    {
        // One allocation reused across iterations. Clearing the nodes and the
        // arena happens outside the timed region, as in bm_parse's prepare().
        c4::yml::Tree tree(cb);
        const c4::yml::ParserOptions opts;
        for(unsigned long long i = 0; i < inner; ++i)
        {
            tree.clear();
            tree.clear_arena();
            const auto begin = std::chrono::steady_clock::now();
            c4::yml::parse_in_arena(filename, src, &tree, opts);
            const auto finish = std::chrono::steady_clock::now();
            const uint64_t this_ns = static_cast<uint64_t>(
                std::chrono::duration_cast<std::chrono::nanoseconds>(finish - begin).count());
            uint64_t current = 0;
            if(!digest_bench_tree(tree, yaml.size(), c4::csubstr{}, &current))
            {
                std::fprintf(stderr, "could not digest the parsed tree\n");
                return 3;
            }
            if(!record(this_ns, current))
                return 3;
        }
    }
    else
    {
        // Emit variants parse once, outside all timed regions.
        c4::yml::Tree tree(cb);
        const c4::yml::ParserOptions opts;
        c4::yml::parse_in_arena(filename, src, &tree, opts);

        if(variant == "emit-size")
        {
            // A counting pass over a zero-length buffer: the returned substr is
            // null with len == required, so the digest sees no emitted bytes.
            // Use a non-null zero-length view so the writer's overlap checks
            // never do arithmetic on a null pointer.
            char dummy = 0;
            c4::substr empty;
            empty.str = &dummy;
            empty.len = 0;
            for(unsigned long long i = 0; i < inner; ++i)
            {
                const auto begin = std::chrono::steady_clock::now();
                const c4::substr res = c4::yml::emit_yaml(tree, c4::yml::EmitOptions{}, empty,
                                                          /*error_on_excess*/ false);
                const auto finish = std::chrono::steady_clock::now();
                const uint64_t this_ns = static_cast<uint64_t>(
                    std::chrono::duration_cast<std::chrono::nanoseconds>(finish - begin).count());
                (void)res;
                uint64_t current = 0;
                if(!digest_bench_tree(tree, yaml.size(), c4::csubstr{}, &current))
                {
                    std::fprintf(stderr, "could not digest the parsed tree\n");
                    return 3;
                }
                if(!record(this_ns, current))
                    return 3;
            }
        }
        else
        {
            // Size the destination once, outside timing. A non-null zero-length
            // view keeps the writer's overlap checks well-defined.
            char dummy = 0;
            c4::substr empty;
            empty.str = &dummy;
            empty.len = 0;
            const c4::substr sized = c4::yml::emit_yaml(tree, c4::yml::EmitOptions{}, empty,
                                                        /*error_on_excess*/ false);
            const size_t required = sized.len;
            std::vector<char> buf(required);
            const bool fixed = variant == "emit-fixed";
            for(unsigned long long i = 0; i < inner; ++i)
            {
                if(fixed && !buf.empty())
                    std::memset(buf.data(), 0, buf.size());
                const auto begin = std::chrono::steady_clock::now();
                const c4::substr res = c4::yml::emit_yaml(tree, c4::yml::EmitOptions{},
                                                          c4::to_substr(buf),
                                                          /*error_on_excess*/ true);
                const auto finish = std::chrono::steady_clock::now();
                const uint64_t this_ns = static_cast<uint64_t>(
                    std::chrono::duration_cast<std::chrono::nanoseconds>(finish - begin).count());
                if(res.len != required || (required != 0 && res.str == nullptr))
                {
                    std::fprintf(stderr, "emission did not fit its sized buffer\n");
                    return 3;
                }
                uint64_t current = 0;
                if(!digest_bench_tree(tree, yaml.size(), res, &current))
                {
                    std::fprintf(stderr, "could not digest the parsed tree\n");
                    return 3;
                }
                if(!record(this_ns, current))
                    return 3;
            }
        }
    }

    std::sort(per_iter_ns.begin(), per_iter_ns.end());
    const uint64_t median_ns = per_iter_ns[per_iter_ns.size() / 2];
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

const char *resolve_error_kind(const std::string &msg)
{
    if(msg.find("multiple anchors:") != std::string::npos) return "MultipleAnchors";
    if(msg.find("missing anchor:") != std::string::npos) return "MissingAnchor";
    if(msg.find("cyclic reference:") != std::string::npos) return "CyclicReference";
    if(msg.find("key references must be to scalars") != std::string::npos) return "KeyTargetNotScalar";
    if(msg.find("merge elements must be maps") != std::string::npos) return "MergeTargetNotMap";
    if(msg.find("malformed ref in inheriting seq") != std::string::npos) return "MalformedMergeSequence";
    if(msg.find("repeated keys.") != std::string::npos) return "RepeatedKeys";
    if(msg.find("aliasing would exceed max size limit") != std::string::npos) return "SizeLimitExceeded";
    return "Unknown";
}

int resolve_canon_main(int argc, char **argv)
{
    if(argc != 5)
    {
        std::fprintf(stderr, "usage: oracle-cpp resolve-canon <flags> <max-multiplier> <hex-input>\n");
        return 2;
    }
    bool ok = false;
    const std::string input = decode_hex(argv[4], &ok);
    if(!ok)
    {
        std::fprintf(stderr, "invalid hex input\n");
        return 2;
    }
    Engine e;
    std::vector<char> buf(input.begin(), input.end());
    c4::substr src = c4::to_substr(buf);
    if(setjmp(g_err_jmp) != 0)
    {
        if(g_err_is_basic)
        {
            std::printf("error %s ", resolve_error_kind(g_err_msg));
            if(g_err_has_node)
                std::printf("%zu\n", g_err_node);
            else
                std::printf("-\n");
        }
        else
        {
            std::printf("parse-error %zu %zu %zu\n", g_err_ymlloc.offset,
                        g_err_ymlloc.line, g_err_ymlloc.col);
        }
        return 0;
    }
    e.engine.parse_in_place_ev("", src);
    c4::yml::ResolveOptions opts;
    const uint32_t flags = static_cast<uint32_t>(std::strtoul(argv[2], nullptr, 0));
    opts.clear_anchors((flags & (1u << 0u)) != 0);
    opts.whole_scope((flags & (1u << 1u)) != 0);
    opts.ignore_missing_anchors((flags & (1u << 2u)) != 0);
    opts.accept_multiple_anchors((flags & (1u << 3u)) != 0);
    opts.pick_last((flags & (1u << 4u)) != 0);
    opts.priority_mergedin((flags & (1u << 5u)) != 0);
    opts.priority_original((flags & (1u << 6u)) != 0);
    opts.keep_repeated_keys((flags & (1u << 7u)) != 0);
    opts.merge_always((flags & (1u << 8u)) != 0);
    opts.err_on_repeated_keys_original((flags & (1u << 9u)) != 0);
    opts.err_on_repeated_keys_mergedin((flags & (1u << 10u)) != 0);
    opts.max_size_multiplier(static_cast<uint32_t>(std::strtoul(argv[3], nullptr, 0)));
    c4::yml::ReferenceResolver resolver(e.cb);
    resolver.resolve(&e.tree, opts);
    std::printf("ok\n");
    print_live_tree("resolved", e.tree, false);
    return 0;
}

int emit_canon_main(int argc, char **argv)
{
    if(argc != 9)
    {
        std::fprintf(stderr, "usage: oracle-cpp emit-canon <yaml|json> <yaml|json> <root|id> <flags> <max-cols> <max-depth> <hex-input>\n");
        return 2;
    }
    bool ok = false;
    const std::string input = decode_hex(argv[8], &ok);
    if(!ok)
    {
        std::fprintf(stderr, "invalid hex input\n");
        return 2;
    }
    Engine e;
    std::vector<char> buf(input.begin(), input.end());
    c4::substr src = c4::to_substr(buf);
    if(setjmp(g_err_jmp) != 0)
    {
        if(g_err_is_basic)
        {
            std::printf("error ");
            print_hex(reinterpret_cast<const unsigned char *>(g_err_msg.data()), g_err_msg.size());
            std::fputc('\n', stdout);
        }
        else
        {
            std::printf("parse-error %zu %zu %zu\n", g_err_ymlloc.offset,
                        g_err_ymlloc.line, g_err_ymlloc.col);
        }
        return 0;
    }
    if(std::string(argv[2]) == "json")
        e.engine.parse_json_in_place_ev("", src);
    else
        e.engine.parse_in_place_ev("", src);
    c4::yml::id_type id = e.tree.root_id();
    if(std::string(argv[4]) != "root")
        id = static_cast<c4::yml::id_type>(std::strtoull(argv[4], nullptr, 10));
    c4::yml::EmitOptions opts;
    const uint32_t flags = static_cast<uint32_t>(std::strtoul(argv[5], nullptr, 0));
    opts.indent_flow_ml((flags & (1u << 0u)) != 0);
    opts.force_flow_spc((flags & (1u << 1u)) != 0);
    opts.emit_nonroot_key((flags & (1u << 2u)) != 0);
    opts.emit_nonroot_dash((flags & (1u << 3u)) != 0);
    opts.json_err_on_stream((flags & (1u << 4u)) != 0);
    opts.json_err_on_tag((flags & (1u << 5u)) != 0);
    opts.json_err_on_anchor((flags & (1u << 6u)) != 0);
    opts.max_cols(static_cast<c4::yml::id_type>(std::strtoull(argv[6], nullptr, 10)));
    opts.max_depth(static_cast<c4::yml::id_type>(std::strtoull(argv[7], nullptr, 10)));
    const bool json = std::string(argv[3]) == "json";
    std::string out;
    c4::substr required;
    if(json)
    {
        char empty = 0;
        required = c4::yml::emit_json(e.tree, id, opts, c4::substr(&empty, size_t(0)), false);
        out = c4::yml::emitrs_json<std::string>(e.tree, id, opts);
    }
    else
    {
        char empty = 0;
        required = c4::yml::emit_yaml(e.tree, id, opts, c4::substr(&empty, size_t(0)), false);
        out = c4::yml::emitrs_yaml<std::string>(e.tree, id, opts);
    }
    std::printf("ok %zu ", required.len);
    print_hex(reinterpret_cast<const unsigned char *>(out.data()), out.size());
    std::fputc('\n', stdout);
    return 0;
}

} // namespace

int main(int argc, char **argv)
{
    if(argc >= 2 && std::string(argv[1]) == "filter")
        return filter_main(argc, argv);

    if(argc >= 2 && std::string(argv[1]) == "events")
        return events_main(argc, argv);

    if(argc >= 2 && std::string(argv[1]) == "events-required")
        return events_required_main(argc, argv);

    if(argc >= 2 && std::string(argv[1]) == "json")
        return json_main(argc, argv);

    if(argc >= 2 && std::string(argv[1]) == "json-required")
        return json_required_main(argc, argv);

    if(argc >= 2 && std::string(argv[1]) == "tree-dump")
        return tree_dump_main(argc, argv);

    if(argc >= 2 && std::string(argv[1]) == "tree-mutate")
        return tree_mutate_main(argc, argv);

    if(argc >= 2 && std::string(argv[1]) == "tree-merge")
        return tree_merge_main(argc, argv);

    if(argc >= 2 && std::string(argv[1]) == "tree-build")
        return tree_build_main(argc, argv);

    if(argc >= 2 && std::string(argv[1]) == "scalar-read")
        return scalar_read_main(argc, argv);

    if(argc >= 2 && std::string(argv[1]) == "scalar-write")
        return scalar_write_main(argc, argv);

    if(argc >= 2 && std::string(argv[1]) == "resolve-canon")
        return resolve_canon_main(argc, argv);

    if(argc >= 2 && std::string(argv[1]) == "emit-canon")
        return emit_canon_main(argc, argv);

    if(argc >= 2 && std::string(argv[1]) == "bench-ints")
        return bench_ints_main(argc, argv);

    if(argc >= 2 && std::string(argv[1]) == "bench-tree")
        return bench_tree_main(argc, argv);

    if(argc >= 2 && std::string(argv[1]) == "suite-events")
        return suite_events_main(argc, argv);

    if(argc != 3 || std::string(argv[1]) != "emit")
    {
        std::fprintf(stderr, "usage: oracle-cpp emit <file.yaml>\n       oracle-cpp filter <style> <indentation> <chomp> <hex-subject>\n       oracle-cpp events [default|unfiltered|resolve|resolve-all] <hex-yaml>\n       oracle-cpp events-required [default|unfiltered|resolve|resolve-all] <hex-yaml>\n       oracle-cpp json <hex-json>\n       oracle-cpp json-required <hex-json>\n       oracle-cpp tree-dump <hex-yaml>\n       oracle-cpp tree-mutate <mutate|duplicate>\n       oracle-cpp tree-merge <map|seq|style|convert|tags>\n       oracle-cpp tree-build <build|retag>\n       oracle-cpp scalar-read <type> <hex-scalar>\n       oracle-cpp suite-events <hex-inputs-file>\n       oracle-cpp bench-ints <file> <inner>\n       oracle-cpp bench-tree <parse-fresh|parse-reserve|parse-reuse|emit-size|emit-buffer|emit-fixed> <file> <inner>\n");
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
