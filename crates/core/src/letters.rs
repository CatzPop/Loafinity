//! Letters as a search sees them: capitals and accents don't matter. The engine shows the text around a find with it, and the window marks the find.

/// A sign of its own that belongs to the letter before it.
pub fn accent(c: char) -> bool { ('\u{300}'..='\u{36f}').contains(&c) }
/// A small letter, without its accent. The index of what was said (`store/src/search.rs`) does the same with Latin letters only. Just the usual ones; any
/// other letter stays as it is.
pub fn small(c: char) -> char {
    const ALL: [&str; 26] = [
        "aàáâãäåāăąǎ", "cçćĉċč", "dď", "eèéêëēĕėęě", "gĝğġģ", "hĥ", "iìíîïĩīĭįǐ", "jĵ", "kķ", "lĺļľ", "nñńņň", "oòóôõöōŏőơǒ", "rŕŗř", "sśŝşšș", "tţťț", "uùúûüũūŭůűųưǔ", "wŵ", "yýÿŷ", "zźżž",
        "αά", "εέ", "ηή", "ιίϊΐ", "οό", "υύϋΰ", "ωώ",
    ];
    let c = c.to_lowercase().next().unwrap_or(c);
    match c {
        _ if c.is_ascii() => c,
        'ё' => 'е', 'й' => 'и', 'ї' => 'і',
        'ạ'..='ặ' => 'a', 'ẹ'..='ệ' => 'e', 'ỉ'..='ị' => 'i', 'ọ'..='ợ' => 'o', 'ụ'..='ự' => 'u', 'ỳ'..='ỹ' => 'y',
        _ => ALL.iter().find(|a| a.contains(c)).and_then(|a| a.chars().next()).unwrap_or(c),
    }
}
