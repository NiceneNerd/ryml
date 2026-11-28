// Share the upstream fixture and preserve its emitrs buffer behavior.
#include "../ext/rapidyaml/bm/bm_emit.cpp"
#include "./ffi.hpp"

namespace {

void emit_rymlrs(bm::State &st, bool json, bool reserve)
{
    const size_t len = s_bm_case->src.size() - 1;
    const uint8_t *src = reinterpret_cast<const uint8_t*>(s_bm_case->src.data());
    RymlRsTree *tree = rymlrs_parse(src, len, false, false);
    if(!tree)
    {
        st.SkipWithError("Rust parse failed");
        return;
    }
    std::string str;
    if(reserve)
        str.resize(2 * len);
    for(auto _ : st)
    {
        str.resize(str.capacity());
        const size_t capacity = str.size();
        uint8_t *out = str.empty() ? nullptr : reinterpret_cast<uint8_t*>(&str[0]);
        size_t required = rymlrs_emit(tree, json, out, capacity);
        if(required == (size_t)-1)
        {
            st.SkipWithError("Rust emission failed");
            break;
        }
        str.resize(required);
        if(required > capacity)
        {
            out = str.empty() ? nullptr : reinterpret_cast<uint8_t*>(&str[0]);
            required = rymlrs_emit(tree, json, out, str.size());
            if(required != str.size())
            {
                st.SkipWithError("Rust emission failed after resizing");
                break;
            }
        }
        bm::DoNotOptimize(str);
    }
    rymlrs_tree_free(tree);
    s_bm_case->report(st);
}

void bm_ryml_rust_yaml_str(bm::State &st)
{
    emit_rymlrs(st, false, false);
}

void bm_ryml_rust_yaml_str_reserve(bm::State &st)
{
    emit_rymlrs(st, false, true);
}

void bm_ryml_rust_json_str(bm::State &st)
{
    emit_rymlrs(st, true, false);
}

void bm_ryml_rust_json_str_reserve(bm::State &st)
{
    emit_rymlrs(st, true, true);
}

BENCHMARK(bm_ryml_rust_yaml_str_reserve);
BENCHMARK(bm_ryml_rust_yaml_str);
BENCHMARK(bm_ryml_rust_json_str_reserve);
BENCHMARK(bm_ryml_rust_json_str);

} // namespace
