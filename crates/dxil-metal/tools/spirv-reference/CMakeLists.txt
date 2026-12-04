cmake_minimum_required(VERSION 3.22.1)
project(port_spirv_reference LANGUAGES C CXX OBJCXX)

# Use upstream's library targets, including its small LLVM reader. Exclude the
# unrelated upstream tools, tests and install rules from the default build.
set(SPIRV_SKIP_TESTS ON CACHE BOOL "")
set(SPIRV_CROSS_ENABLE_TESTS OFF CACHE BOOL "")
add_subdirectory("${DXIL_SOURCE}" upstream EXCLUDE_FROM_ALL)
add_executable(translate translate.mm)
target_link_libraries(translate PRIVATE dxil-spirv-c-static spirv-cross-msl "-framework Foundation")
set_target_properties(spirv-val spirv-opt PROPERTIES RUNTIME_OUTPUT_DIRECTORY "${CMAKE_BINARY_DIR}")
add_dependencies(translate spirv-val spirv-opt)
target_compile_options(translate PRIVATE -fobjc-arc -Wall -Wextra -Werror)
set_target_properties(translate PROPERTIES OBJCXX_STANDARD 17)

add_executable(gpu gpu.mm)
target_link_libraries(gpu PRIVATE "-framework Foundation" "-framework Metal")
target_compile_options(gpu PRIVATE -fobjc-arc -Wall -Wextra -Werror)
set_target_properties(gpu PROPERTIES OBJCXX_STANDARD 17)
