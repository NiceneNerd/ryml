cmake_minimum_required(VERSION 3.13)
project(ryml-rust-benchmarks LANGUAGES C CXX)

set(RYML_BUILD_BENCHMARKS ON CACHE BOOL "" FORCE)
set(RYML_BUILD_TESTS OFF CACHE BOOL "" FORCE)
set(RYML_INSTALL OFF CACHE BOOL "" FORCE)
add_subdirectory(${CMAKE_CURRENT_SOURCE_DIR}/../ext/rapidyaml
                 ${CMAKE_CURRENT_BINARY_DIR}/rapidyaml
                 EXCLUDE_FROM_ALL)

find_program(CARGO_EXECUTABLE cargo REQUIRED)
find_package(Threads REQUIRED)

set(RYMLRS_BM_TARGET_DIR ${CMAKE_CURRENT_BINARY_DIR}/cargo)
set(RYMLRS_BM_LIBRARY ${RYMLRS_BM_TARGET_DIR}/release/librymlrs_bm.a)
file(GLOB_RECURSE RYMLRS_BM_RUST_SOURCES CONFIGURE_DEPENDS
     ${CMAKE_CURRENT_SOURCE_DIR}/../crates/ryml/src/*.rs
     ${CMAKE_CURRENT_SOURCE_DIR}/ffi/src/*.rs)
add_custom_command(
    OUTPUT ${RYMLRS_BM_LIBRARY}
    COMMAND ${CARGO_EXECUTABLE} build --release --package rymlrs-bm
            --target-dir ${RYMLRS_BM_TARGET_DIR}
    WORKING_DIRECTORY ${CMAKE_CURRENT_SOURCE_DIR}/..
    DEPENDS
        ${RYMLRS_BM_RUST_SOURCES}
        ${CMAKE_CURRENT_SOURCE_DIR}/../Cargo.toml
        ${CMAKE_CURRENT_SOURCE_DIR}/../Cargo.lock
        ${CMAKE_CURRENT_SOURCE_DIR}/../crates/ryml/Cargo.toml
        ${CMAKE_CURRENT_SOURCE_DIR}/ffi/Cargo.toml
    COMMENT "Building the native Rust benchmark library"
    VERBATIM)
add_custom_target(rymlrs-bm-cargo DEPENDS ${RYMLRS_BM_LIBRARY})
add_library(rymlrs-bm STATIC IMPORTED GLOBAL)
set_target_properties(rymlrs-bm PROPERTIES IMPORTED_LOCATION ${RYMLRS_BM_LIBRARY})
add_dependencies(rymlrs-bm rymlrs-bm-cargo)

function(ryml_rust_benchmark target original wrapper)
    get_target_property(sources ${target} SOURCES)
    list(FILTER sources EXCLUDE REGEX "${original}$")
    list(APPEND sources ${CMAKE_CURRENT_SOURCE_DIR}/${wrapper})
    set_property(TARGET ${target} PROPERTY SOURCES "${sources}")
    target_link_libraries(${target} PRIVATE rymlrs-bm Threads::Threads ${CMAKE_DL_LIBS} m)
endfunction()

ryml_rust_benchmark(ryml-bm-parse bm_parse.cpp bm_rymlrs_parse.cpp)
ryml_rust_benchmark(ryml-bm-emit bm_emit.cpp bm_rymlrs_emit.cpp)
