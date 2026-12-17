cmake_minimum_required(VERSION 3.16)
project(papapad_fcitx_bridge LANGUAGES CXX)

set(CMAKE_CXX_STANDARD 20)
set(CMAKE_CXX_STANDARD_REQUIRED ON)

find_package(PkgConfig REQUIRED)
pkg_check_modules(FCITX5 REQUIRED IMPORTED_TARGET Fcitx5Core Fcitx5Module Fcitx5Utils)

add_library(papapad_fcitx_bridge SHARED papapad_fcitx_bridge.cpp)
target_link_libraries(papapad_fcitx_bridge PRIVATE PkgConfig::FCITX5)
