#ifndef RYMLRS_BM_FFI_HPP_
#define RYMLRS_BM_FFI_HPP_

#include <cstddef>
#include <cstdint>

struct RymlRsTree;
struct RymlRsSession;

extern "C" {

RymlRsTree *rymlrs_parse(const uint8_t *src, size_t len, bool json, bool nofilter);
RymlRsTree *rymlrs_parse_inplace(uint8_t *src, size_t len, bool json, bool nofilter);
RymlRsTree *rymlrs_tree_with_capacity(size_t capacity);
bool rymlrs_tree_prepare(RymlRsTree *tree, size_t capacity);
RymlRsTree *rymlrs_parse_reusing(RymlRsTree *tree, const uint8_t *src, size_t len, bool json, bool nofilter);
void rymlrs_tree_free(RymlRsTree *tree);

RymlRsSession *rymlrs_session_new(bool json, bool nofilter, bool arena);
bool rymlrs_session_prepare(RymlRsSession *session, const uint8_t *src, size_t len, size_t capacity);
bool rymlrs_session_parse(RymlRsSession *session);
bool rymlrs_session_parse_arena(RymlRsSession *session, const uint8_t *src, size_t len);
RymlRsTree *rymlrs_session_take(RymlRsSession *session);
void rymlrs_session_free(RymlRsSession *session);

size_t rymlrs_emit(const RymlRsTree *tree, bool json, uint8_t *out, size_t capacity);

}

#endif
