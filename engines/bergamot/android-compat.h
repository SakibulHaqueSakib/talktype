// Force-included in every Bergamot C++ file for Android (minSdk 24). Marian's bundled Pathie uses
// glob() and iconv(), which bionic only has from API 28. Dictation never calls either (file names
// are UTF-8 on Android: PATHIE_ASSUME_UTF8_ON_UNIX), so they fail cleanly instead of leaving
// undefined symbols that would stop the library loading on API 24-27.
#pragma once
#if defined(__ANDROID__)
#include <fenv.h> // simd_utils.h uses fesetround without it
#if defined(__x86_64__)
#include <immintrin.h> // faiss uses __m128 without it
#endif
#endif
#if defined(__ANDROID__) && __ANDROID_API__ < 28
#include <errno.h>
#include <glob.h>
#include <iconv.h>
static inline int glob(const char *, int, int (*)(const char *, int), glob_t *) { return GLOB_NOMATCH; }
static inline void globfree(glob_t *) {}
static inline iconv_t iconv_open(const char *, const char *) { errno = EINVAL; return (iconv_t)-1; }
static inline size_t iconv(iconv_t, char **, size_t *, char **, size_t *) { errno = EINVAL; return (size_t)-1; }
static inline int iconv_close(iconv_t) { return 0; }
#endif
