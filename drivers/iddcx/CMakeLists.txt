# SPDX-License-Identifier: MIT OR Apache-2.0
cmake_minimum_required(VERSION 3.20)

project(BeamVirtualDisplay LANGUAGES CXX)

if(NOT WIN32)
    message(FATAL_ERROR "BeamVirtualDisplay is a Windows UMDF 2 driver and can only be built on Windows.")
endif()

set(CMAKE_CXX_STANDARD 17)
set(CMAKE_CXX_STANDARD_REQUIRED ON)
set(CMAKE_CXX_EXTENSIONS OFF)

# ---------------------------------------------------------------------------
# Locate the WDK and its IddCx import stub.
# ---------------------------------------------------------------------------
set(_wdk_roots "")
foreach(_var WDK_ROOT WindowsSdkDir)
    if(DEFINED ${_var} AND NOT "${${_var}}" STREQUAL "")
        list(APPEND _wdk_roots "${${_var}}")
    endif()
endforeach()
if(DEFINED ENV{WDK_ROOT} AND NOT "$ENV{WDK_ROOT}" STREQUAL "")
    list(APPEND _wdk_roots "$ENV{WDK_ROOT}")
endif()
if(DEFINED ENV{WindowsSdkDir} AND NOT "$ENV{WindowsSdkDir}" STREQUAL "")
    list(APPEND _wdk_roots "$ENV{WindowsSdkDir}")
endif()
if(DEFINED ENV{WDKContentRoot} AND NOT "$ENV{WDKContentRoot}" STREQUAL "")
    list(APPEND _wdk_roots "$ENV{WDKContentRoot}")
endif()
list(REMOVE_DUPLICATES _wdk_roots)

set(_beam_arch "x64")
if(CMAKE_GENERATOR_PLATFORM)
    string(TOLOWER "${CMAKE_GENERATOR_PLATFORM}" _beam_platform)
    if(_beam_platform MATCHES "arm64")
        set(_beam_arch "arm64")
    elseif(_beam_platform MATCHES "x86|win32")
        set(_beam_arch "x86")
    endif()
elseif(CMAKE_SIZEOF_VOID_P EQUAL 4)
    set(_beam_arch "x86")
endif()

set(_iddcx_stub "")
set(_wdk_root_used "")
set(_wdk_version "")
foreach(_root IN LISTS _wdk_roots)
    file(TO_CMAKE_PATH "${_root}" _root_cmake)
    file(GLOB _iddcx_candidates
         "${_root_cmake}/Lib/*/um/${_beam_arch}/IddCxStub.lib")
    if(_iddcx_candidates)
        list(SORT _iddcx_candidates)
        list(GET _iddcx_candidates -1 _iddcx_latest)
        string(REGEX REPLACE "/um/${_beam_arch}/IddCxStub\\.lib$" ""
               _version_dir "${_iddcx_latest}")
        get_filename_component(_wdk_version "${_version_dir}" NAME)
        get_filename_component(_version_lib_dir "${_version_dir}" DIRECTORY)
        get_filename_component(_wdk_root_used "${_version_lib_dir}" DIRECTORY)
        set(_iddcx_stub "${_iddcx_latest}")
        break()
    endif()
endforeach()

if(NOT _iddcx_stub)
    message(FATAL_ERROR
        "IddCxStub.lib was not found. Install the Windows Driver Kit and set "
        "WDK_ROOT (for example C:/Program Files (x86)/Windows Kits/10) or "
        "WindowsSdkDir to the Windows Kits root.")
endif()

message(STATUS "BeamVirtualDisplay: WDK root   = ${_wdk_root_used}")
message(STATUS "BeamVirtualDisplay: WDK version= ${_wdk_version}")
message(STATUS "BeamVirtualDisplay: IddCx stub = ${_iddcx_stub}")

# ---------------------------------------------------------------------------
# Driver target.
# ---------------------------------------------------------------------------
add_library(BeamVirtualDisplay SHARED
    Driver.cpp
    Driver.h
    EdidBuilder.cpp
    EdidBuilder.h
    BeamVddIoctl.h
)

target_include_directories(BeamVirtualDisplay SYSTEM PRIVATE
    "${_wdk_root_used}/Include/${_wdk_version}/um"
    "${_wdk_root_used}/Include/${_wdk_version}/shared"
)
target_include_directories(BeamVirtualDisplay PRIVATE
    "${CMAKE_CURRENT_SOURCE_DIR}"
)

target_compile_definitions(BeamVirtualDisplay PRIVATE
    WIN32_LEAN_AND_MEAN
    NOMINMAX
    _WIN32_WINNT=0x0A00
    WINVER=0x0A00
    UMDF_VERSION_MAJOR=2
    UMDF_VERSION_MINOR=15
)

if(MSVC)
    target_compile_options(BeamVirtualDisplay PRIVATE /W4 /permissive-)
endif()

target_link_libraries(BeamVirtualDisplay PRIVATE
    "${_iddcx_stub}"
    d3d11
    dxgi
)

set_target_properties(BeamVirtualDisplay PROPERTIES
    PREFIX ""
    OUTPUT_NAME "BeamVirtualDisplay"
    SUFFIX ".dll"
)

# Copy the INF next to the built UMDF DLL so the driver package can be staged.
add_custom_command(TARGET BeamVirtualDisplay POST_BUILD
    COMMAND ${CMAKE_COMMAND} -E copy_if_different
            "${CMAKE_CURRENT_SOURCE_DIR}/BeamVirtualDisplay.inf"
            "$<TARGET_FILE_DIR:BeamVirtualDisplay>/BeamVirtualDisplay.inf"
    COMMENT "Copying BeamVirtualDisplay.inf beside the driver binary"
)

install(TARGETS BeamVirtualDisplay
        RUNTIME DESTINATION "UMDF"
)
install(FILES "${CMAKE_CURRENT_SOURCE_DIR}/BeamVirtualDisplay.inf"
        DESTINATION "UMDF"
)
