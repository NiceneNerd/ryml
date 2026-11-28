// Include the upstream translation unit so the Rust cases share its fixture,
// command line handling, timing policy, and throughput reporting.
#include "../ext/rapidyaml/bm/bm_parse.cpp"
#include "./ffi.hpp"

namespace {

enum class Storage { Arena, Inplace };
enum class Allocation { Fresh, Reserve, Reuse, ReuseReserve };

void parse_rymlrs(bm::State &st, Storage storage, Allocation allocation, bool json, bool nofilter)
{
    if(json && !s_bm_case->is_json)
    {
        st.SkipWithError("not a json file");
        return;
    }
    const size_t len = s_bm_case->src.size() - 1;
    const uint8_t *src = reinterpret_cast<const uint8_t*>(s_bm_case->src.data());
    uint8_t *in_place = reinterpret_cast<uint8_t*>(s_bm_case->in_place.data());
    const bool reuse = allocation == Allocation::Reuse || allocation == Allocation::ReuseReserve;
    const bool reserve = allocation == Allocation::Reserve || allocation == Allocation::ReuseReserve;
    const size_t cap = reserve
        ? (size_t)estimate_capacity(c4::to_csubstr(s_bm_case->src).trimr('\0'))
        : 0;
    RymlRsTree *tree = nullptr;
    RymlRsSession *session = nullptr;
    if(nofilter || (storage == Storage::Inplace && allocation != Allocation::Fresh) ||
       (storage == Storage::Arena && reuse))
        session = rymlrs_session_new(json, nofilter, storage == Storage::Arena);
    for(auto _ : st)
    {
        if(session)
        {
            st.PauseTiming();
            const uint8_t *parse_src = src;
            if(storage == Storage::Inplace)
            {
                s_bm_case->prepare(kResetInPlace);
                parse_src = in_place;
            }
            const bool prepared = rymlrs_session_prepare(session, parse_src, len, cap);
            st.ResumeTiming();
            const bool parsed = prepared && (storage == Storage::Arena
                ? rymlrs_session_parse_arena(session, src, len)
                : rymlrs_session_parse(session));
            if(!prepared || !parsed)
            {
                st.SkipWithError("Rust parse failed");
                break;
            }
            if(!reuse)
                tree = rymlrs_session_take(session);
        }
        else if(storage == Storage::Arena && allocation == Allocation::Fresh)
        {
            tree = rymlrs_parse(src, len, json, nofilter);
        }
        else if(storage == Storage::Inplace && allocation == Allocation::Fresh)
        {
            s_bm_case->prepare(st, kResetInPlace);
            tree = rymlrs_parse_inplace(in_place, len, json, nofilter);
        }
        else if(storage == Storage::Arena && allocation == Allocation::Reserve)
        {
            st.PauseTiming();
            tree = rymlrs_tree_with_capacity(cap);
            st.ResumeTiming();
            if(tree)
                tree = rymlrs_parse_reusing(tree, src, len, json, nofilter);
        }
        if(!reuse && !tree)
        {
            st.SkipWithError("Rust parse failed");
            break;
        }
        if(reuse)
            bm::DoNotOptimize(session);
        else
            bm::DoNotOptimize(tree);
        if(!reuse)
        {
            rymlrs_tree_free(tree);
            tree = nullptr;
        }
    }
    rymlrs_tree_free(tree);
    rymlrs_session_free(session);
    s_bm_case->report(st);
}

} // namespace

#define RYMLRS_PARSE(name, storage, allocation, json, nofilter)                 \
    void name(bm::State &st)                                                    \
    {                                                                            \
        parse_rymlrs(st, Storage::storage, Allocation::allocation, json, nofilter); \
    }                                                                            \
    BENCHMARK(name)

RYMLRS_PARSE(bm_ryml_rust_yaml_arena, Arena, Fresh, false, false);
RYMLRS_PARSE(bm_ryml_rust_yaml_arena_reserve, Arena, Reserve, false, false);
RYMLRS_PARSE(bm_ryml_rust_yaml_arena_reuse, Arena, Reuse, false, false);
RYMLRS_PARSE(bm_ryml_rust_yaml_arena_reuse_reserve, Arena, ReuseReserve, false, false);
RYMLRS_PARSE(bm_ryml_rust_yaml_arena_nofilter, Arena, Fresh, false, true);
RYMLRS_PARSE(bm_ryml_rust_yaml_arena_nofilter_reserve, Arena, Reserve, false, true);
RYMLRS_PARSE(bm_ryml_rust_yaml_arena_reuse_nofilter, Arena, Reuse, false, true);
RYMLRS_PARSE(bm_ryml_rust_yaml_arena_reuse_nofilter_reserve, Arena, ReuseReserve, false, true);

RYMLRS_PARSE(bm_ryml_rust_yaml_inplace, Inplace, Fresh, false, false);
RYMLRS_PARSE(bm_ryml_rust_yaml_inplace_reserve, Inplace, Reserve, false, false);
RYMLRS_PARSE(bm_ryml_rust_yaml_inplace_reuse, Inplace, Reuse, false, false);
RYMLRS_PARSE(bm_ryml_rust_yaml_inplace_reuse_reserve, Inplace, ReuseReserve, false, false);
RYMLRS_PARSE(bm_ryml_rust_yaml_inplace_nofilter, Inplace, Fresh, false, true);
RYMLRS_PARSE(bm_ryml_rust_yaml_inplace_nofilter_reserve, Inplace, Reserve, false, true);
RYMLRS_PARSE(bm_ryml_rust_yaml_inplace_reuse_nofilter, Inplace, Reuse, false, true);
RYMLRS_PARSE(bm_ryml_rust_yaml_inplace_reuse_nofilter_reserve, Inplace, ReuseReserve, false, true);

RYMLRS_PARSE(bm_ryml_rust_json_arena, Arena, Fresh, true, false);
RYMLRS_PARSE(bm_ryml_rust_json_arena_reserve, Arena, Reserve, true, false);
RYMLRS_PARSE(bm_ryml_rust_json_arena_reuse, Arena, Reuse, true, false);
RYMLRS_PARSE(bm_ryml_rust_json_arena_reuse_reserve, Arena, ReuseReserve, true, false);
RYMLRS_PARSE(bm_ryml_rust_json_arena_nofilter, Arena, Fresh, true, true);
RYMLRS_PARSE(bm_ryml_rust_json_arena_nofilter_reserve, Arena, Reserve, true, true);
RYMLRS_PARSE(bm_ryml_rust_json_arena_reuse_nofilter, Arena, Reuse, true, true);
RYMLRS_PARSE(bm_ryml_rust_json_arena_reuse_nofilter_reserve, Arena, ReuseReserve, true, true);

RYMLRS_PARSE(bm_ryml_rust_json_inplace, Inplace, Fresh, true, false);
RYMLRS_PARSE(bm_ryml_rust_json_inplace_reserve, Inplace, Reserve, true, false);
RYMLRS_PARSE(bm_ryml_rust_json_inplace_reuse, Inplace, Reuse, true, false);
RYMLRS_PARSE(bm_ryml_rust_json_inplace_reuse_reserve, Inplace, ReuseReserve, true, false);
RYMLRS_PARSE(bm_ryml_rust_json_inplace_nofilter, Inplace, Fresh, true, true);
RYMLRS_PARSE(bm_ryml_rust_json_inplace_nofilter_reserve, Inplace, Reserve, true, true);
RYMLRS_PARSE(bm_ryml_rust_json_inplace_reuse_nofilter, Inplace, Reuse, true, true);
RYMLRS_PARSE(bm_ryml_rust_json_inplace_reuse_nofilter_reserve, Inplace, ReuseReserve, true, true);

#undef RYMLRS_PARSE
