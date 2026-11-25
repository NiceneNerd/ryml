cmake_minimum_required(VERSION 3.13)
project(ryml-oracle-cpp LANGUAGES CXX)

# Dev-only differential oracle for the Rust port. Builds the C++ rapidyaml
# from the pinned submodule at ext/rapidyaml (commit 9eb7ceb2, decision D18).
# No Rust crate may depend on this directory or on the submodule; only this
# CMake project and the C++ benchmark baselines touch it.
set(RYML_EXTRA_INTS ON CACHE BOOL "" FORCE) # for the integer-events handler
add_subdirectory(${CMAKE_CURRENT_SOURCE_DIR}/../../ext/rapidyaml
                 ${CMAKE_CURRENT_BINARY_DIR}/rapidyaml
                 EXCLUDE_FROM_ALL)

add_executable(oracle-cpp main.cpp
    ${CMAKE_CURRENT_SOURCE_DIR}/../../ext/rapidyaml/src_extra/c4/yml/extra/ints_to_testsuite.cpp)
target_link_libraries(oracle-cpp PRIVATE ryml::ryml)
