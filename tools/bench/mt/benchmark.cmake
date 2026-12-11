# Included from Bergamot's project() so the benchmark uses its CMake targets.
# Marian's bundled Faiss also needs LAPACK when using the system BLAS.
find_package(LAPACK REQUIRED)
cmake_language(DEFER CALL set_property TARGET marian APPEND PROPERTY
               INTERFACE_LINK_LIBRARIES LAPACK::LAPACK)

add_executable(mt-bench "${CMAKE_CURRENT_LIST_DIR}/benchmark.cpp")
target_compile_features(mt-bench PRIVATE cxx_std_17)
target_link_libraries(mt-bench PRIVATE bergamot-translator-source)

find_library(MT_OPENCC NAMES opencc libopencc.so.1.1 libopencc.so.1)
if(MT_OPENCC)
  target_link_libraries(mt-bench PRIVATE "${MT_OPENCC}")
  target_compile_definitions(mt-bench PRIVATE MT_HAVE_OPENCC)
endif()
