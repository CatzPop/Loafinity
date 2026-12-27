//! Writing lines, and the small things both dialects need.

use serde_json::Value;
use std::{fs::{File, OpenOptions}, io::{Read, Seek, SeekFrom, Write}, path::Path, time::{SystemTime, UNIX_EPOCH}};

/// One line to whoever started us, at once. Nobody there any more: nothing left to do, so the program ends.
pub fn say(v: &Value) { say_raw(&format!("{v}\n")) }
pub fn say_raw(text: &str) {
    let mut o = std::io::stdout().lock();
    if o.write_all(text.as_bytes()).and_then(|()| o.flush()).is_err() { std::process::exit(3) }
}

pub fn new_id() -> String { uuid::Uuid::new_v4().to_string() }
pub fn now_ms() -> u64 { SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64) }

/// `2026-12-27T03:32:22.378Z`
pub fn now_text() -> String { iso(now_ms()) }
pub fn iso(ms: u64) -> String {
    let (days, rest) = (ms / 86_400_000, ms % 86_400_000);
    // Days since 1970 to a date, by counting from 1 March 0000 (Howard Hinnant's way).
    let z = days + 719_468;
    let (era, doe) = (z / 146_097, z % 146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let (d, m) = (doy - (153 * mp + 2) / 5 + 1, if mp < 10 { mp + 3 } else { mp - 9 });
    let y = yoe + era * 400 + u64::from(m <= 2);
    format!("{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}.{:03}Z", rest / 3_600_000, rest / 60_000 % 60, rest / 1000 % 60, rest % 1000)
}

/// Opened to add lines. A half line of a crash is closed first, so the next one doesn't stick to it.
pub fn open_to_add(path: &Path) -> std::io::Result<File> {
    if let Some(p) = path.parent() { std::fs::create_dir_all(p)?; }
    let mut f = OpenOptions::new().read(true).append(true).create(true).open(path)?;
    if f.metadata()?.len() > 0 {
        let mut last = [0];
        f.seek(SeekFrom::End(-1))?;
        f.read_exact(&mut last)?;
        if last != *b"\n" { f.write_all(b"\n")?; }
    }
    Ok(f)
}

/// The lines of a file that are JSON; a half one of a crash is left out. No file: none.
pub fn read_lines(path: &Path) -> std::io::Result<Vec<Value>> {
    match std::fs::read(path) {
        Ok(b) => Ok(b.split(|c| *c == b'\n').filter_map(|l| serde_json::from_slice(l).ok()).collect()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(vec![]),
        Err(e) => Err(e),
    }
}

/// Cuts a line in the middle of this id, the worst place for whoever looks for it.
pub fn half_way<'a>(line: &'a str, id: Option<&str>) -> &'a str {
    let mut at = id.and_then(|id| line.find(id).map(|i| i + id.len() / 2)).unwrap_or(line.len() / 2);
    while !line.is_char_boundary(at) { at -= 1; }
    &line[..at]
}

#[cfg(test)]
mod tests {
    #[test]
    fn dates() {
        assert_eq!(super::iso(1_798_342_342_378), "2026-12-27T03:32:22.378Z");
        assert_eq!(super::iso(951_782_400_000), "2000-02-29T00:00:00.000Z");
    }
    #[test]
    fn a_line_is_cut_inside_the_id() { assert_eq!(super::half_way(r#"{"a":"é","id":"12345678"}"#, Some("12345678")), r#"{"a":"é","id":"1234"#); }
}
