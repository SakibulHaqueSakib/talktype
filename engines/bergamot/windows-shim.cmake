# Included via CMAKE_PROJECT_bergamot_translator_INCLUDE on Windows.
# Builds talktype_bergamot.dll exporting only TalkType's C shim and OpenCC's
# C API, keeping Bergamot's internal protobuf/sentencepiece/marian symbols and
# static /MT CRT completely isolated from Rust and sherpa-onnx.

# ssplit links static pcre2-8-static.lib, so pcre2.h must not emit dllimport.
add_compile_definitions(PCRE2_STATIC)

cmake_language(DEFER CALL _talktype_add_bergamot_dll)

function(_talktype_add_bergamot_dll)
  add_library(talktype_bergamot SHARED
    "${TALKTYPE_SHIM_CPP}"
    "${TALKTYPE_DEF_FILE}"
  )
  target_compile_features(talktype_bergamot PRIVATE cxx_std_17)
  target_compile_definitions(talktype_bergamot PRIVATE NDEBUG)
  target_link_libraries(talktype_bergamot PRIVATE
    bergamot-translator-source
    "${TALKTYPE_OPENCC_LIB}"
    "${TALKTYPE_MARISA_LIB}"
  )
  set_target_properties(talktype_bergamot PROPERTIES
    RUNTIME_OUTPUT_DIRECTORY "${CMAKE_BINARY_DIR}/dist"
    ARCHIVE_OUTPUT_DIRECTORY "${CMAKE_BINARY_DIR}/dist"
    RUNTIME_OUTPUT_DIRECTORY_RELEASE "${CMAKE_BINARY_DIR}/dist"
    ARCHIVE_OUTPUT_DIRECTORY_RELEASE "${CMAKE_BINARY_DIR}/dist"
  )
endfunction()
