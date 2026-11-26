cmake_minimum_required(VERSION 3.22.1)
project(beam_aaudio)

add_library(beam_aaudio SHARED aaudio_bridge.cpp)

find_library(log-lib log)
find_library(aaudio-lib aaudio)

target_link_libraries(beam_aaudio ${aaudio-lib} ${log-lib})
target_compile_features(beam_aaudio PRIVATE cxx_std_17)
