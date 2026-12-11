#include <chrono>
#include <iostream>
#include <memory>
#include <stdexcept>
#include <string>
#include <string_view>
#include <sys/resource.h>
#include <utility>
#include <vector>

#include "translator/service.h"

#ifdef MT_HAVE_OPENCC
// The OpenCC runtime provides this stable C API even without development headers.
extern "C" {
void *opencc_open(const char *);
int opencc_close(void *);
char *opencc_convert_utf8(void *, const char *, size_t);
void opencc_convert_utf8_free(char *);
}
#endif

using namespace marian::bergamot;
using Clock = std::chrono::steady_clock;

double milliseconds(Clock::time_point start) {
  return std::chrono::duration<double, std::milli>(Clock::now() - start).count();
}

class ScriptConversion {
 public:
  explicit ScriptConversion(const std::string &config) {
    if (config == "-") return;
#ifdef MT_HAVE_OPENCC
    void *handle = opencc_open(config.c_str());
    if (handle == reinterpret_cast<void *>(-1)) {
      throw std::runtime_error("OpenCC could not load " + config);
    }
    handle_.reset(handle);
#else
    throw std::runtime_error("OpenCC is unavailable");
#endif
  }

  std::string convert(std::string text) const {
#ifdef MT_HAVE_OPENCC
    if (handle_) {
      std::unique_ptr<char, decltype(&opencc_convert_utf8_free)> converted(
          opencc_convert_utf8(handle_.get(), text.data(), text.size()), opencc_convert_utf8_free);
      if (!converted) throw std::runtime_error("OpenCC conversion failed");
      return converted.get();
    }
#endif
    return text;
  }

 private:
#ifdef MT_HAVE_OPENCC
  std::unique_ptr<void, decltype(&opencc_close)> handle_{nullptr, opencc_close};
#endif
};

void apply_cantonese_lexicon(std::string &text) {
  // Small R-a probe from the app plan. These substitutions are not context-aware.
  for (const auto &[from, to] : {std::pair<std::string_view, std::string_view>{"佢", "他"},
                                 {"嘅", "的"}, {"唔", "不"}, {"咗", "了"}}) {
    size_t pos = 0;
    while ((pos = text.find(from, pos)) != std::string::npos) {
      text.replace(pos, from.size(), to);
      pos += to.size();
    }
  }
}

int main(int argc, char **argv) try {
  if (argc == 2 && std::string_view(argv[1]) == "--opencc") {
#ifdef MT_HAVE_OPENCC
    ScriptConversion probe("hk2t.json");
    return 0;
#else
    return 1;
#endif
  }
  if (argc == 3 && std::string_view(argv[1]) == "--convert") {
    ScriptConversion conversion(argv[2]);
    for (std::string line; std::getline(std::cin, line);) {
      std::cout << conversion.convert(std::move(line)) << '\n';
    }
    return 0;
  }
  if (argc < 4 || argc > 5) {
    throw std::runtime_error("usage: mt-bench PRE|yue|yue-raw POST FIRST.yml [SECOND.yml]");
  }

  const std::string_view pre_mode = argv[1];
  ScriptConversion pre(pre_mode == "yue" ? "hk2t.json" : pre_mode == "yue-raw" ? "-" : argv[1]);
  ScriptConversion post(argv[2]);
  BlockingService service({});
  const std::vector<ResponseOptions> options(1);
  std::vector<std::shared_ptr<TranslationModel>> models;

  const auto start_load = Clock::now();
  for (int i = 3; i < argc; ++i) {
    models.push_back(std::make_shared<TranslationModel>(parseOptionsFromFilePath(argv[i])));
  }
  const double constructor_ms = milliseconds(start_load);

  const auto translate = [&](const std::string &source) {
    auto input = pre.convert(source);
    if (pre_mode == "yue" || pre_mode == "yue-raw") apply_cantonese_lexicon(input);
    auto response = models.size() == 1
        ? service.translateMultiple(models[0], {std::move(input)}, options)
        : service.pivotMultiple(models[0], models[1], {std::move(input)}, options);
    return post.convert(std::move(response.at(0).target.text));
  };

  std::string source;
  if (!std::getline(std::cin, source) || source.empty()) throw std::runtime_error("empty input");
  const auto start_cold = Clock::now();
  translate(source);  // The first call initializes the model backends lazily.
  std::cout << constructor_ms << '\t' << milliseconds(start_cold) << '\n';

  do {
    const auto start = Clock::now();
    auto output = translate(source);
    const double elapsed_ms = milliseconds(start);
    for (char &ch : output) {
      if (ch == '\n' || ch == '\r' || ch == '\t') ch = ' ';
    }
    std::cout << elapsed_ms << '\t' << output << '\n';
  } while (std::getline(std::cin, source));

  rusage usage{};
  if (getrusage(RUSAGE_SELF, &usage) != 0) throw std::runtime_error("getrusage failed");
  std::cout << usage.ru_maxrss << '\n';
  return 0;
} catch (const std::exception &e) {
  std::cerr << e.what() << '\n';
  return 1;
}
