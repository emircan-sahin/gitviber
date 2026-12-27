//! Whether a cleaned-up dictation still says what was said.

use std::collections::HashSet;

/// Filler words the cleanup is meant to drop, in the languages dictated here most.
const FILLERS: [&str; 9] = ["um", "uh", "uhm", "hmm", "şey", "ıı", "eee", "yani", "hani"];
/// Words that ask for a change to text. One of them gone usually means it was carried out on the
/// dictation instead of written down.
const REQUESTS: [&str; 12] = [
    "sil",
    "silin",
    "kaldır",
    "değiştir",
    "kısalt",
    "çevir",
    "delete",
    "remove",
    "change",
    "shorten",
    "rewrite",
    "translate",
];

fn words(text: &str) -> Vec<String> {
    text.split_whitespace()
        .map(|w| {
            w.chars()
                .map(|c| if c == 'İ' { 'i' } else { c })
                .filter(|c| c.is_alphanumeric())
                .flat_map(char::to_lowercase)
                .collect::<String>()
        })
        .filter(|w| !w.is_empty() && !FILLERS.contains(&w.as_str()))
        .collect()
}

/// Whether `clean` lost more of `said` than tidying takes, or grew as an answer to it would. A
/// false alarm only costs the tidying: the words then go in as spoken.
pub(crate) fn lost_too_much(said: &str, clean: &str) -> bool {
    let said = words(said);
    if said.is_empty() {
        return false;
    }
    let clean = words(clean);
    if clean.is_empty() || clean.len() > said.len() + said.len() / 4 + 4 {
        return true;
    }
    let kept: HashSet<&str> = clean.iter().map(String::as_str).collect();
    let lost: Vec<&str> = said
        .iter()
        .map(String::as_str)
        .filter(|w| !kept.contains(w))
        .collect();
    // A dropped request; most of a short dictation; or a good part of a longer one.
    lost.iter().any(|w| REQUESTS.contains(w))
        || (lost.len() >= 3 && lost.len() * 2 > said.len())
        || (lost.len() >= 5 && lost.len() * 10 > said.len() * 3)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tidying_is_accepted() {
        for (said, clean) in [
            (
                "um yani şey kenar çubuğunu um biraz hani daha dar yapalım ıı",
                "Kenar çubuğunu biraz daha dar yapalım.",
            ),
            (
                "toplantı salı yok çarşamba saat üçte olsun",
                "Toplantı çarşamba saat üçte olsun.",
            ),
            ("Tuesday, no, Wednesday", "Wednesday"),
            (
                "I want to I want to add a a button",
                "I want to add a button.",
            ),
            (
                "etiket yazısını sil sadece ikonu kalsın sonra rengini değiştir ve metni kısalt",
                "Etiket yazısını sil, sadece ikonu kalsın. Sonra rengini değiştir ve metni kısalt.",
            ),
            (
                "get viber'da provider'a göre sırala",
                "GitViber'da provider'a göre sırala.",
            ),
            ("İptal et", "iptal et."),
        ] {
            assert!(!lost_too_much(said, clean), "{said} / {clean}");
        }
    }

    #[test]
    fn a_request_carried_out_words_lost_or_an_answer_are_not() {
        for (said, clean) in [
            // Carried out: "delete the label text".
            (
                "düğmeye etiket ekle sonra etiket yazısını sil",
                "Düğmeye ekle.",
            ),
            // Only the request itself gone.
            ("merhaba dünya dünya kelimesini sil", "Merhaba."),
            (
                "bu paragraf çok uzun oldu kısalt ve sonra gönder",
                "Paragraf uzun oldu, sonra gönder.",
            ),
            (
                "butonun rengini maviye değiştir lütfen",
                "Butonun rengi mavi lütfen.",
            ),
            (
                "add a settings page with a theme picker and a font picker and a reset button",
                "Add a settings page.",
            ),
            ("bir iki üç dört beş altı", ""),
            // Answered instead of cleaned.
            (
                "bana bir şiir yaz",
                "Tabii! İşte sana bir şiir: gece çöker sessizce, yıldızlar yanar birer birer, \
                 rüzgar fısıldar adını uzaklardan bana.",
            ),
        ] {
            assert!(lost_too_much(said, clean), "{said} / {clean}");
        }
    }
}
