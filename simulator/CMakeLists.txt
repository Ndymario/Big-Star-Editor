# bigstar-sim: the program behind Simulate. It runs a level in melonDS's core and talks to the host over its standard
# input and output; see docs/simulation.md.
cmake_minimum_required(VERSION 3.16)
project(bigstar-sim C CXX)

if (NOT CMAKE_BUILD_TYPE)
    set(CMAKE_BUILD_TYPE Release)
endif()

set(CMAKE_CXX_STANDARD 17)
set(CMAKE_POLICY_VERSION_MINIMUM 3.5)

# Only the core, and only its interpreter: no window, no OpenGL, no code generation.
set(BUILD_QT_SDL OFF CACHE BOOL "" FORCE)
set(ENABLE_JIT OFF CACHE BOOL "" FORCE)
set(ENABLE_OGLRENDERER OFF CACHE BOOL "" FORCE)
set(ENABLE_GDBSTUB OFF CACHE BOOL "" FORCE)
set(ENABLE_LTO_RELEASE OFF CACHE BOOL "" FORCE)

include(FetchContent)
FetchContent_Declare(melonds
    URL https://github.com/melonDS-emu/melonDS/archive/8fa251f40ef40db3987bc4c5786e78ad9e5db294.tar.gz
    URL_HASH SHA256=cb7dacbba66519ea46f615eefedb01a58a44c11f849e8ed8dcff13e0c66f5420)
FetchContent_MakeAvailable(melonds)

add_executable(bigstar-sim main.cpp platform.cpp)
target_include_directories(bigstar-sim PRIVATE ${melonds_SOURCE_DIR}/src)
target_link_libraries(bigstar-sim PRIVATE core)
