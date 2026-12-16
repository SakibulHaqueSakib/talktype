//! Golden tests for what a spoken phrase means (plan §4.4): exact phrases in
//! five languages, number words, English everywhere, and near-misses.

use talktype_core::{Command, Commands, Intent, Language};

use Intent::*;

/// Enough Traditional-to-Simplified for these tests; dictation uses OpenCC
/// (tested in talktype-desktop).
fn t2s(text: &str) -> String {
    text.chars()
        .map(|c| match c {
            '刪' => '删',
            '個' => '个',
            '詞' => '词',
            '換' => '换',
            '兩' => '两',
            '請' => '请',
            '該' => '该',
            '停' => '停',
            '聽' => '听',
            '寫' => '写',
            '撤' => '撤',
            '銷' => '销',
            '還' => '还',
            c => c,
        })
        .collect()
}

fn parse(language: Language, heard: &str) -> Option<Command> {
    Commands::new(language, Box::new(t2s)).parse(heard)
}

fn edit(intent: Intent) -> Option<Command> {
    Some(Command::Edit(intent))
}

#[track_caller]
fn all(language: Language, cases: &[(&str, Option<Command>)]) {
    for (heard, expected) in cases {
        assert_eq!(parse(language, heard), *expected, "{language:?}: {heard:?}");
    }
}

#[test]
fn english() {
    all(
        Language::English,
        &[
            ("delete", edit(DeleteWords(1))),
            ("please delete that", edit(DeleteSegment)),
            ("delete 1 words", edit(DeleteWords(1))),
            ("delete two", edit(DeleteWords(2))),
            ("new line please", edit(NewLine)),
            ("delete word", edit(DeleteWords(1))),
            ("Uh, DELETE three words, please!", edit(DeleteWords(3))),
            ("erase", edit(DeleteWords(1))),
            ("delete last 3 words", edit(DeleteWords(3))),
            ("erase three", edit(DeleteWords(3))),
            ("back space", Some(Command::Backspace)),
            ("erase sentence", Some(Command::DeleteSentence)),
            ("delete last sentence", Some(Command::DeleteSentence)),
            ("erase last phrase", edit(DeleteSegment)),
            ("delete all", Some(Command::DeleteAll)),
            ("redo", Some(Command::Redo)),
            ("select last word", Some(Command::SelectWord)),
            ("select last sentence", Some(Command::SelectSentence)),
            ("select all", Some(Command::SelectAll)),
            ("copy", Some(Command::Copy)),
            ("cut", Some(Command::Cut)),
            ("paste", Some(Command::Paste)),
            ("send", Some(Command::Send)),
            ("enter", Some(Command::Send)),
            ("newline", edit(NewLine)),
            ("Delete last word.", edit(DeleteWords(1))),
            ("delete the last word", edit(DeleteWords(1))),
            ("Delete one word", edit(DeleteWords(1))),
            ("delete two words", edit(DeleteWords(2))),
            ("Delete 2 words.", edit(DeleteWords(2))),
            ("delete last three words", edit(DeleteWords(3))),
            ("Delete the last fifteen words!", edit(DeleteWords(15))),
            ("delete the last twenty words", edit(DeleteWords(20))),
            ("delete 20 words", edit(DeleteWords(20))),
            ("delete that", edit(DeleteSegment)),
            ("Scratch that.", edit(DeleteSegment)),
            ("  DELETE   THAT  ", edit(DeleteSegment)),
            ("undo", edit(Undo)),
            ("Undo that.", edit(Undo)),
            ("new line", edit(NewLine)),
            ("New paragraph.", edit(NewParagraph)),
            ("stop", Some(Command::Stop)),
            ("stop listening", Some(Command::Stop)),
            ("Stop dictation.", Some(Command::Stop)),
        ],
    );
}

#[test]
fn english_near_misses_are_not_commands() {
    all(
        Language::English,
        &[
            ("", None),
            ("hello world", None),
            ("delete the word", None),
            ("delete that word", None),
            ("delete that now", None),
            ("i said delete that", None),
            ("delete 21 words", None),
            ("delete 0 words", None),
            ("delete 02 words", None),
            ("delete 2.5 words", None),
            ("delete to words", None),
            ("delete for words", None),
            ("delete 2.5", None),
            ("delete -two words", None),
            ("delete -\"two\" words", None),
            ("delete 2 0 words", None),
            ("delete 1২ words", None),
            ("delete all please", None),
            ("please send", None),
            ("uh enter", None),
            ("copy and paste", None),
            ("don't enter", None),
            ("uh um delete", None),
            ("please delete please", None),
            ("delete please three words", None),
            ("delete twenty one words", None),
            ("undo it", None),
            ("new lines", None),
            ("stop listening to me", None),
        ],
    );
}

#[test]
fn spanish_with_accents_and_number_words() {
    all(
        Language::Spanish,
        &[
            ("borrar 1 palabras", edit(DeleteWords(1))),
            ("por favor borra eso", edit(DeleteSegment)),
            ("borrar palabra", edit(DeleteWords(1))),
            ("Borra la última palabra.", edit(DeleteWords(1))),
            ("borra la ultima palabra", edit(DeleteWords(1))),
            ("borrar una palabra", edit(DeleteWords(1))),
            ("borra dos palabras", edit(DeleteWords(2))),
            (
                "Elimina las últimas dieciséis palabras",
                edit(DeleteWords(16)),
            ),
            ("eliminar veinte palabras", edit(DeleteWords(20))),
            ("borrar 7 palabras", edit(DeleteWords(7))),
            ("borra eso", edit(DeleteSegment)),
            ("Deshacer.", edit(Undo)),
            ("deshaz eso", edit(Undo)),
            ("nueva línea", edit(NewLine)),
            ("Nueva linea", edit(NewLine)),
            ("nuevo párrafo", edit(NewParagraph)),
            ("deja de escuchar", Some(Command::Stop)),
            ("¡Detén el dictado!", Some(Command::Stop)),
            // English works everywhere.
            ("delete that", edit(DeleteSegment)),
            ("delete three words", edit(DeleteWords(3))),
            ("stop listening", Some(Command::Stop)),
            // Near-misses.
            ("borra esa", None),
            ("borrar veintiuna palabras", None),
            ("nueva", None),
        ],
    );
}

#[test]
fn bengali_with_digits_number_words_and_suffixes() {
    all(
        Language::Bengali,
        &[
            ("শব্দ মুছুন", edit(DeleteWords(1))),
            ("শব্দ মুছুন।", edit(DeleteWords(1))),
            ("একটি শব্দ মুছুন", edit(DeleteWords(1))),
            ("তিনটি শব্দ মুছুন", edit(DeleteWords(3))),
            ("৩ টি শব্দ মুছুন", edit(DeleteWords(3))),
            ("৩টি শব্দ মুছুন", edit(DeleteWords(3))),
            ("দুটি শব্দ মুছুন", edit(DeleteWords(2))),
            ("দুটো শব্দ মুছো", edit(DeleteWords(2))),
            ("শেষ পাঁচটি শব্দ মুছুন", edit(DeleteWords(5))),
            ("১২ শব্দ মুছুন", edit(DeleteWords(12))),
            ("বিশটি শব্দ মুছুন", edit(DeleteWords(20))),
            ("ওটা মুছুন", edit(DeleteSegment)),
            ("আনডু", edit(Undo)),
            ("নতুন লাইন", edit(NewLine)),
            ("নতুন অনুচ্ছেদ", edit(NewParagraph)),
            ("শোনা বন্ধ করুন", Some(Command::Stop)),
            ("delete that", edit(DeleteSegment)),
            ("new paragraph", edit(NewParagraph)),
            // Near-misses.
            ("একুশটি শব্দ মুছুন", None),
            ("শব্দ", None),
            ("ওটা", None),
            ("আমি শব্দ মুছুন", None),
        ],
    );
}

#[test]
fn mandarin_in_either_script_with_chinese_numerals() {
    all(
        Language::Mandarin,
        &[
            ("请删除那个", edit(DeleteSegment)),
            ("删除", edit(DeleteWords(1))),
            ("删除一个词", edit(DeleteWords(1))),
            ("刪除一個詞", edit(DeleteWords(1))),
            ("删除两个词。", edit(DeleteWords(2))),
            ("刪除兩個詞", edit(DeleteWords(2))),
            ("删除 三个 词", edit(DeleteWords(3))),
            ("删除十个词", edit(DeleteWords(10))),
            ("删除十五个词", edit(DeleteWords(15))),
            ("删除二十个词", edit(DeleteWords(20))),
            ("删除最后5个词", edit(DeleteWords(5))),
            ("删除那个", edit(DeleteSegment)),
            ("删掉那个", edit(DeleteSegment)),
            ("删除这句", Some(Command::DeleteSentence)),
            ("删除这句话", Some(Command::DeleteSentence)),
            ("删掉这句", Some(Command::DeleteSentence)),
            ("請刪除兩個詞", edit(DeleteWords(2))),
            ("撤销", edit(Undo)),
            ("换行", edit(NewLine)),
            ("換行", edit(NewLine)),
            ("新段落", edit(NewParagraph)),
            ("停止听写", Some(Command::Stop)),
            ("停止聽寫", Some(Command::Stop)),
            ("delete that", edit(DeleteSegment)),
            ("undo", edit(Undo)),
            // Near-misses.
            ("删除二十一个词", None),
            ("删除个词", None),
            ("换行吧", None),
        ],
    );
}

#[test]
fn cantonese_phrases_and_english() {
    all(
        Language::Cantonese,
        &[
            ("删走", edit(DeleteWords(1))),
            ("唔该删除嗰个", edit(DeleteSegment)),
            ("删走两个词", edit(DeleteWords(2))),
            ("刪除三個詞", edit(DeleteWords(3))),
            ("删除嗰个", edit(DeleteSegment)),
            ("删走嗰个", edit(DeleteSegment)),
            ("删除那个", edit(DeleteSegment)),
            ("删除嗰句", Some(Command::DeleteSentence)),
            ("删除呢句", Some(Command::DeleteSentence)),
            ("唔該刪走兩個詞", edit(DeleteWords(2))),
            ("还原", edit(Undo)),
            ("還原", edit(Undo)),
            ("换行", edit(NewLine)),
            ("新段落", edit(NewParagraph)),
            ("停止收音", Some(Command::Stop)),
            ("scratch that", edit(DeleteSegment)),
        ],
    );
}

#[test]
fn a_phrase_in_another_language_is_not_a_command() {
    all(
        Language::English,
        &[("borra eso", None), ("删除那个", None), ("ওটা মুছুন", None)],
    );
    all(Language::Spanish, &[("শব্দ মুছুন", None), ("换行", None)]);
}

#[test]
fn only_english_is_marked_as_checked() {
    for (language, reviewed) in [
        (Language::English, true),
        (Language::Bengali, false),
        (Language::Spanish, false),
        (Language::Mandarin, false),
        (Language::Cantonese, false),
    ] {
        assert_eq!(
            Commands::plain(language).reviewed(),
            reviewed,
            "{language:?}"
        );
    }
}

#[test]
fn a_count_is_a_whole_unsigned_integer_or_a_number_word() {
    for language in [Language::English, Language::Spanish, Language::Bengali] {
        let say = |count: &str| match language {
            Language::English => format!("delete {count} words"),
            Language::Spanish => format!("borra {count} palabras"),
            _ => format!("{count}টি শব্দ মুছুন"),
        };
        for count in [
            "-2", "+2", "2.0", "2.5", "2,0", "1,5", ".2", "−2", "–2", "2.00", "02", "0", "21",
            "1²", "⑩", "-!2", "２.０", "- 2", "+ 2", "− 2", "2 . 0", "2 , 5", "2 .0", "2. 0",
            ". 2", "2 - 3",
        ] {
            assert_eq!(parse(language, &say(count)), None, "{language:?} {count:?}");
        }
        // A full stop after the count, before the next word (not before a suffix).
        for count in ["2", "20", "7", "2."] {
            if language == Language::Bengali && count.ends_with('.') {
                continue;
            }
            assert_eq!(
                parse(language, &say(count)),
                edit(DeleteWords(count.trim_end_matches('.').parse().unwrap())),
                "{language:?} {count:?}"
            );
        }
    }
    for language in [Language::Mandarin, Language::Cantonese] {
        for (heard, expected) in [
            ("删除2个词", edit(DeleteWords(2))),
            ("删除20个词", edit(DeleteWords(20))),
            ("删除2.0个词", None),
            ("删除-2个词", None),
            ("删除-！2个词", None),
            ("删除1²个词", None),
            ("删除⑩个词", None),
            ("删除+2个词", None),
            ("删除2,0个词", None),
            ("删除2。0个词", None),
            ("删除2 . 0个词", None),
            ("删除 - 2个词", None),
            ("删除 + 2个词", None),
            ("删除2 。 0个词", None),
            ("删除2，0个词", None),
            ("删除二点五个词", None),
            ("删除2 0个词", None),
            ("删除二，十个词", None),
            ("删除二，，十个词", None),
            ("删除 二 十 个 词", edit(DeleteWords(20))),
            ("删除2十个词", None),
            ("删除二 1个词", None),
            ("删除-二个词", None),
            ("删除零十个词", None),
            ("删除两十个词", None),
            ("删除2 0 个词", None),
            ("删除2　0个词", None),
        ] {
            assert_eq!(parse(language, heard), expected, "{language:?} {heard:?}");
        }
    }
}

#[test]
fn a_command_that_ends_in_a_digit_run_does_not_panic() {
    for language in [
        Language::English,
        Language::Spanish,
        Language::Bengali,
        Language::Mandarin,
        Language::Cantonese,
    ] {
        assert_eq!(parse(language, "delete 2"), edit(DeleteWords(2)));
        let local_count = if matches!(language, Language::Mandarin | Language::Cantonese) {
            edit(DeleteWords(2))
        } else {
            None
        };
        assert_eq!(parse(language, "删除2"), local_count);
        for heard in ["2", "", " ", "-", "2 ", "2 .", "02"] {
            assert_eq!(parse(language, heard), None, "{language:?} {heard:?}");
        }
    }
}

#[test]
fn conflicting_matches_across_languages_are_refused() {
    // Simulate a script conversion introducing a collision with an English alias.
    let commands = Commands::new(
        Language::Mandarin,
        Box::new(|text| {
            if text == "undo" {
                "换行".into()
            } else {
                text.into()
            }
        }),
    );
    assert!(commands.parse_unambiguous("undo").is_err());
    assert_eq!(commands.parse("undo"), None);
    // Multiple matching entries are fine when they agree on the action and count.
    assert_eq!(
        parse(Language::English, "delete one word"),
        edit(DeleteWords(1))
    );
}
