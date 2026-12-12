# Project hook for build-android.sh (CMAKE_PROJECT_bergamot_translator_INCLUDE). The directory goes
# in through include_directories because CMake quotes it (the checkout path may hold spaces).
include_directories(BEFORE "${CMAKE_CURRENT_LIST_DIR}")
add_compile_options("$<$<COMPILE_LANGUAGE:CXX>:SHELL:-include android-compat.h>")
add_compile_definitions(PATHIE_ASSUME_UTF8_ON_UNIX)
if(ANDROID_ABI STREQUAL "arm64-v8a")
  # Marian sets these in its own directory only; Bergamot's targets include the same headers and need them
  # too (simd_utils' NEON path, ruy GEMM). core/talktype-mt/build.rs repeats them for its shim.
  add_compile_definitions(ARM FMA SSE USE_RUY_SGEMM=1)
  add_compile_options("$<$<COMPILE_LANGUAGE:CXX>:-flax-vector-conversions>")
endif()
