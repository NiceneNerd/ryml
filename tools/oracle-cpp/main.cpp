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
// The integer-event and canonical-tree-dump subcommands that the
// differential harness compares against land in Phase 2.

#include <ryml.hpp>
#include <ryml_std.hpp>

#include <c4/yml/parse_engine.hpp>
#include <c4/yml/event_handler_tree.hpp>

#include <csetjmp>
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

void error_parse_cb(c4::csubstr /*msg*/, c4::yml::ErrorDataParse const & /*errdata*/, void * /*user*/)
{
    g_had_err = true;
    std::longjmp(g_err_jmp, 1);
}

void error_basic_cb(c4::csubstr /*msg*/, c4::yml::ErrorDataBasic const & /*errdata*/, void * /*user*/)
{
    g_had_err = true;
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

    if(argc != 3 || std::string(argv[1]) != "emit")
    {
        std::fprintf(stderr, "usage: oracle-cpp emit <file.yaml>\n       oracle-cpp filter <style> <indentation> <chomp> <hex-subject>\n");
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
