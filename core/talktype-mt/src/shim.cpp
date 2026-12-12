// A C interface to Bergamot: load a model, translate with it, free it.
// Errors come back as a malloc'd message; no exception crosses into Rust.

#include <cstdlib>
#include <cstring>
#include <memory>
#include <mutex>
#include <string>

#ifdef _WIN32
#define tt_strdup _strdup
#else
#define tt_strdup strdup
#endif

#include "common/logging.h"
#include "translator/parser.h"
#include "translator/service.h"

using marian::bergamot::BlockingService;
using marian::bergamot::parseOptionsFromString;
using marian::bergamot::ResponseOptions;
using marian::bergamot::TranslationModel;

struct tt_model {
  std::shared_ptr<TranslationModel> model;
};

namespace {

// Neither BlockingService nor Marian is thread-safe.
std::mutex lock;

// One per process: it registers global loggers.
BlockingService &service() {
  static BlockingService instance({});
  return instance;
}

template <class F>
auto guarded(char **error, F body) -> decltype(body()) {
  std::lock_guard<std::mutex> held(lock);
  try {
    marian::setThrowExceptionOnAbort(true);  // not std::abort()
    return body();
  } catch (const std::exception &e) {
    *error = tt_strdup(e.what());
  } catch (...) {
    *error = tt_strdup("unknown C++ exception");
  }
  return nullptr;
}

}  // namespace

extern "C" {

tt_model *tt_load(const char *config, char **error) {
  return guarded(error, [&]() -> tt_model * {
    service();
    return new tt_model{std::make_shared<TranslationModel>(parseOptionsFromString(config))};
  });
}

char *tt_translate(const tt_model *model, const char *text, size_t length, char **error) {
  return guarded(error, [&]() -> char * {
    auto responses = service().translateMultiple(model->model, {std::string(text, length)},
                                                 std::vector<ResponseOptions>(1));
    return tt_strdup(responses.at(0).target.text.c_str());
  });
}

void tt_free(tt_model *model) {
  std::lock_guard<std::mutex> held(lock);
  delete model;
}

void tt_string_free(char *text) { free(text); }

}  // extern "C"
