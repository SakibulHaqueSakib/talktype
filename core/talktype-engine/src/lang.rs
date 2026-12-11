//! The five dictation languages and what each one runs (plan §2.3).

use talktype_core::Language;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Lang {
    En,
    Bn,
    Es,
    Zh,
    Yue,
}

/// The script Mandarin is typed in. Cantonese is always Traditional (HK).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Script {
    Hans,
    Hant,
}

impl Lang {
    /// In the order the language hotkey cycles through.
    const ALL: [Self; 5] = [Self::En, Self::Bn, Self::Es, Self::Zh, Self::Yue];

    pub fn parse(code: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|lang| lang.code() == code)
    }

    pub fn next(self) -> Self {
        Self::ALL[(self as usize + 1) % Self::ALL.len()]
    }

    pub fn code(self) -> &'static str {
        match self {
            Self::En => "en",
            Self::Bn => "bn",
            Self::Es => "es",
            Self::Zh => "zh",
            Self::Yue => "yue",
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::En => "English",
            Self::Bn => "Bengali",
            Self::Es => "Spanish",
            Self::Zh => "Mandarin",
            Self::Yue => "Cantonese",
        }
    }

    pub fn core(self) -> Language {
        match self {
            Self::En => Language::English,
            Self::Bn => Language::Bengali,
            Self::Es => Language::Spanish,
            Self::Zh => Language::Mandarin,
            Self::Yue => Language::Cantonese,
        }
    }

    /// What the translator reads: the recognizer's words, after OpenCC.
    #[cfg(feature = "native")]
    pub fn mt(self, script: Script) -> talktype_mt::Lang {
        use talktype_mt::Lang as Mt;
        match self {
            Self::En => Mt::En,
            Self::Bn => Mt::Bn,
            Self::Es => Mt::Es,
            Self::Zh if script == Script::Hans => Mt::ZhHans,
            Self::Zh => Mt::ZhHant,
            Self::Yue => Mt::Yue,
        }
    }

    /// Directory of the recognizer's files in models/cache.
    pub fn model(self) -> &'static str {
        match self {
            Self::En => "sherpa-onnx-streaming-zipformer-en-2023-06-21",
            Self::Bn => "sherpa-onnx-streaming-zipformer-bn-vosk-2026-02-09",
            Self::Es => "sherpa-onnx-nemo-canary-180m-flash-en-es-de-fr-int8",
            Self::Zh => "sherpa-onnx-streaming-zipformer-multi-zh-hans-2023-12-12",
            // Its licence is unstated: for local development only.
            Self::Yue => "sherpa-onnx-streaming-paraformer-trilingual-zh-cantonese-en",
        }
    }

    /// Canary writes its own punctuation and casing (plan §2.4).
    pub fn punctuates_itself(self) -> bool {
        self == Self::Es
    }

    /// The OpenCC conversion for the recognizer's (Simplified) output.
    pub fn opencc(self, script: Script) -> Option<&'static str> {
        match self {
            // Taiwan's character forms (才, not the 纔 of plain "s2t").
            Self::Zh if script == Script::Hant => Some("s2tw.json"),
            Self::Yue => Some("s2hk.json"),
            _ => None,
        }
    }
}

impl Script {
    pub fn parse(name: &str) -> Option<Self> {
        match name {
            "hans" => Some(Self::Hans),
            "hant" => Some(Self::Hant),
            _ => None,
        }
    }

    /// Simplified for the locales of mainland China and Singapore.
    pub fn from_locale() -> Self {
        let locale = ["LC_ALL", "LC_MESSAGES", "LANG"]
            .into_iter()
            .filter_map(|name| std::env::var(name).ok())
            .find(|value| !value.is_empty());
        Self::for_locale(locale.as_deref().unwrap_or(""))
    }

    fn for_locale(locale: &str) -> Self {
        if locale.starts_with("zh_CN") || locale.starts_with("zh_SG") {
            Self::Hans
        } else {
            Self::Hant
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cycles_through_all_five_and_picks_the_script() {
        let codes: Vec<_> = std::iter::successors(Some(Lang::En), |lang| Some(lang.next()))
            .take(6)
            .map(Lang::code)
            .collect();
        assert_eq!(codes, ["en", "bn", "es", "zh", "yue", "en"]);
        assert_eq!(Script::for_locale("zh_CN.UTF-8"), Script::Hans);
        assert_eq!(Script::for_locale("zh_SG"), Script::Hans);
        assert_eq!(Script::for_locale("zh_HK.UTF-8"), Script::Hant);
        assert_eq!(Script::for_locale("en_US.UTF-8"), Script::Hant);
        assert_eq!(Lang::Zh.opencc(Script::Hans), None);
        assert_eq!(Lang::Yue.opencc(Script::Hans), Some("s2hk.json"));
    }
}
