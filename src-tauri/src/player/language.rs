// Elementary-stream language tags are shared by the track menu and episode preferences.
fn known(base: &str) -> Option<(&'static str, &'static str)> {
    Some(match base {
        "en" | "eng" => ("en", "Inglés"),
        "es" | "spa" => ("es", "Español"),
        "fr" | "fra" | "fre" => ("fr", "Francés"),
        "de" | "deu" | "ger" => ("de", "Alemán"),
        "pt" | "por" => ("pt", "Portugués"),
        "it" | "ita" => ("it", "Italiano"),
        "zh" | "zho" | "chi" => ("zh", "Chino"),
        "ja" | "jpn" => ("ja", "Japonés"),
        "ko" | "kor" => ("ko", "Coreano"),
        "ru" | "rus" => ("ru", "Ruso"),
        "ar" | "ara" => ("ar", "Árabe"),
        "hi" | "hin" => ("hi", "Hindi"),
        "bn" | "ben" => ("bn", "Bengalí"),
        "ur" | "urd" => ("ur", "Urdu"),
        "id" | "ind" => ("id", "Indonesio"),
        "fa" | "fas" | "per" => ("fa", "Persa"),
        "nl" | "nld" | "dut" => ("nl", "Neerlandés"),
        "el" | "ell" | "gre" => ("el", "Griego"),
        "tr" | "tur" => ("tr", "Turco"),
        "he" | "heb" => ("he", "Hebreo"),
        "pl" | "pol" => ("pl", "Polaco"),
        "uk" | "ukr" => ("uk", "Ucraniano"),
        "cs" | "ces" | "cze" => ("cs", "Checo"),
        "sk" | "slk" | "slo" => ("sk", "Eslovaco"),
        "hu" | "hun" => ("hu", "Húngaro"),
        "ro" | "ron" | "rum" => ("ro", "Rumano"),
        "bg" | "bul" => ("bg", "Búlgaro"),
        "sr" | "srp" => ("sr", "Serbio"),
        "hr" | "hrv" => ("hr", "Croata"),
        "sl" | "slv" => ("sl", "Esloveno"),
        "sv" | "swe" => ("sv", "Sueco"),
        "fi" | "fin" => ("fi", "Finés"),
        "da" | "dan" => ("da", "Danés"),
        "no" | "nor" => ("no", "Noruego"),
        "nb" | "nob" => ("nb", "Noruego bokmål"),
        "nn" | "nno" => ("nn", "Noruego nynorsk"),
        "is" | "isl" | "ice" => ("is", "Islandés"),
        "et" | "est" => ("et", "Estonio"),
        "lv" | "lav" => ("lv", "Letón"),
        "lt" | "lit" => ("lt", "Lituano"),
        "vi" | "vie" => ("vi", "Vietnamita"),
        "th" | "tha" => ("th", "Tailandés"),
        "ta" | "tam" => ("ta", "Tamil"),
        "te" | "tel" => ("te", "Telugu"),
        "mr" | "mar" => ("mr", "Maratí"),
        "gu" | "guj" => ("gu", "Guyaratí"),
        "pa" | "pan" => ("pa", "Punyabí"),
        "kn" | "kan" => ("kn", "Canarés"),
        "ml" | "mal" => ("ml", "Malayálam"),
        "ms" | "msa" | "may" => ("ms", "Malayo"),
        "tl" | "tgl" => ("tl", "Tagalo"),
        "ca" | "cat" => ("ca", "Catalán"),
        "eu" | "eus" | "baq" => ("eu", "Euskera"),
        "gl" | "glg" => ("gl", "Gallego"),
        _ => return None,
    })
}

pub(crate) fn name_source(tag: &str) -> Option<&'static str> {
    let base = tag.trim().split(['-', '_']).next()?;
    known(&base.to_ascii_lowercase()).map(|(_, name)| name)
}

pub(crate) fn language_tag(raw: &str) -> Option<String> {
    if raw.len() > 40 {
        return None;
    }
    let raw = raw.trim().to_ascii_lowercase().replace('_', "-");
    let mut parts = raw.split('-');
    let first = parts.next()?;
    if !(2..=3).contains(&first.len())
        || !first.bytes().all(|b| b.is_ascii_alphabetic())
        || matches!(first, "und" | "zxx" | "mul" | "mis")
    {
        return None;
    }
    let base = known(first).map_or(first, |(code, _)| code);
    let mut tag = String::from(base);
    for part in parts {
        if !(1..=8).contains(&part.len()) || !part.bytes().all(|b| b.is_ascii_alphanumeric()) {
            return None;
        }
        tag.push('-');
        tag.push_str(part);
    }
    Some(tag)
}
