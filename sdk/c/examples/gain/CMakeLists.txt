# Gain: the C example node kind, as the shared library its manifest names.
#
#   cmake -S . -B build        (add -G "Visual Studio 17 2022" on Windows if
#   cmake --build build         you want the IDE generator)
#
# The artefact lands in bin/weave-gain on every platform -- the name
# weave-plugin.toml's `path` names. Weave opens whatever path the manifest
# gives it, so one name for all three is simpler than libgain.so,
# libgain.dylib and gain.dll. Drop the two PREFIX/SUFFIX lines to get the
# platform's own spelling, and point `path` at that.
#
# Then `weave-dev check .` and `weave-dev conform .`.

cmake_minimum_required(VERSION 3.20)
project(weave_gain LANGUAGES C)

add_library(gain SHARED src/gain.c)

target_include_directories(gain PRIVATE "${CMAKE_CURRENT_SOURCE_DIR}/../../include")

set_target_properties(gain PROPERTIES
    C_STANDARD 11
    C_STANDARD_REQUIRED ON
    # Only the symbols marked WEAVE_EXPORT are visible, as weave-dev compiles it.
    C_VISIBILITY_PRESET hidden
    # bin/weave-gain, with no lib prefix and no .so/.dylib/.dll suffix.
    OUTPUT_NAME weave-gain
    PREFIX ""
    SUFFIX ""
    LIBRARY_OUTPUT_DIRECTORY "${CMAKE_CURRENT_SOURCE_DIR}/bin"
    RUNTIME_OUTPUT_DIRECTORY "${CMAKE_CURRENT_SOURCE_DIR}/bin"
    # The import library is a build artefact, not something Weave loads.
    ARCHIVE_OUTPUT_DIRECTORY "${CMAKE_CURRENT_BINARY_DIR}/lib")

# A multi-config generator (Visual Studio, Xcode) would otherwise write
# bin/Debug/weave-gain, which the manifest does not name.
foreach(config ${CMAKE_CONFIGURATION_TYPES})
    string(TOUPPER "${config}" CONFIG)
    set_target_properties(gain PROPERTIES
        LIBRARY_OUTPUT_DIRECTORY_${CONFIG} "${CMAKE_CURRENT_SOURCE_DIR}/bin"
        RUNTIME_OUTPUT_DIRECTORY_${CONFIG} "${CMAKE_CURRENT_SOURCE_DIR}/bin"
        ARCHIVE_OUTPUT_DIRECTORY_${CONFIG} "${CMAKE_CURRENT_BINARY_DIR}/lib")
endforeach()

target_compile_options(gain PRIVATE
    $<$<OR:$<C_COMPILER_ID:GNU>,$<C_COMPILER_ID:Clang>,$<C_COMPILER_ID:AppleClang>>:-Wall -Wextra>
    $<$<C_COMPILER_ID:MSVC>:/W4 /utf-8>)
