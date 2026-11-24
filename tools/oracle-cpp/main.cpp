// oracle-cpp - dev-only differential oracle for the Rust ryml port.
//
// Phase 0 smoke: parse a YAML file into an arena-owned tree and re-emit it.
// This proves the pinned C++ submodule (ext/rapidyaml @ 9eb7ceb2) builds and
// runs. The integer-event and canonical-tree-dump subcommands that the
// differential harness compares against land in Phase 2.

#include <ryml.hpp>
#include <ryml_std.hpp>

#include <cstdio>
#include <fstream>
#include <sstream>
#include <string>

int main(int argc, char **argv)
{
    if(argc != 3 || std::string(argv[1]) != "emit")
    {
        std::fprintf(stderr, "usage: oracle-cpp emit <file.yaml>\n");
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
