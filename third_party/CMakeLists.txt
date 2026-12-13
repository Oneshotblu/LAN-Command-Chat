# Builds lancc_pyrowave.dll: PyroWave + the small C ABI in lancc_pyrowave.cpp, in one DLL that needs
# nothing but KERNEL32/USER32 (the C runtime is linked in, like the app's own; Vulkan is loaded
# at run time by volk, so the DLL loads fine on a PC without Vulkan and just reports "unavailable").
#
# Use build-pyrowave.ps1, which fetches the pinned sources and runs this with the MSVC tools:
#   third_party/pyrowave          https://github.com/Themaister/pyrowave   (MIT)
#   third_party/pyrowave/Granite  https://github.com/Themaister/Granite    (MIT; only the Vulkan layer is built)
cmake_minimum_required(VERSION 3.27)
cmake_policy(SET CMP0091 NEW)
set(CMAKE_MSVC_RUNTIME_LIBRARY "MultiThreaded")
set(CMAKE_BUILD_TYPE Release CACHE STRING "")
project(lancc_pyrowave LANGUAGES CXX C)
set(CMAKE_CXX_STANDARD 14)
set(CMAKE_C_STANDARD 99)

# The same Granite settings PyroWave's own CMakeLists uses for its plain (no tools) build.
set(GRANITE_VULKAN_SHADER_MANAGER_RUNTIME_COMPILER OFF CACHE BOOL "" FORCE)
set(GRANITE_SHADER_COMPILER_OPTIMIZE OFF CACHE BOOL "" FORCE)
set(GRANITE_POSITION_INDEPENDENT ON CACHE BOOL "" FORCE)
set(GRANITE_SHIPPING ON CACHE BOOL "" FORCE)
set(GRANITE_VULKAN_SPIRV_CROSS OFF CACHE BOOL "" FORCE)
set(GRANITE_VULKAN_SYSTEM_HANDLES OFF CACHE BOOL "" FORCE)
set(GRANITE_RENDERER OFF CACHE BOOL "" FORCE)
set(GRANITE_VULKAN_FOSSILIZE OFF CACHE BOOL "" FORCE)
set(GRANITE_FFMPEG OFF CACHE BOOL "" FORCE)
set(GRANITE_FFMPEG_VULKAN OFF CACHE BOOL "" FORCE)
set(GRANITE_PLATFORM "null" CACHE STRING "" FORCE)
add_subdirectory(pyrowave/Granite Granite EXCLUDE_FROM_ALL)
add_subdirectory(pyrowave pyrowave EXCLUDE_FROM_ALL)

add_library(lancc_pyrowave SHARED
        lancc_pyrowave.cpp
        pyrowave/pyrowave_c.cpp
        pyrowave/Granite/video/scaler.cpp)
target_include_directories(lancc_pyrowave PRIVATE pyrowave pyrowave/shaders pyrowave/Granite/video)
target_compile_definitions(lancc_pyrowave PRIVATE _CRT_SECURE_NO_WARNINGS)
target_compile_options(lancc_pyrowave PRIVATE /wd4267 /wd4244 /wd4309 /wd4005 /MP)
target_link_libraries(lancc_pyrowave PRIVATE pyrowave granite-vulkan granite-math granite-volk-headers)
