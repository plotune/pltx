//! Text channels (FORMAT.md): one Unicode code point per sample, all at the text's time, and 0 ends a text.

use crate::{Kind, Reader, Source};
use std::io;

/// One text of a text channel, such as a note written during a recording.
#[derive(Clone, Debug, PartialEq)]
pub struct Note {
    pub time: f64,
    pub text: String,
}

/// The texts of a text channel, in file order. A text without its closing 0 (a file cut short) is left out; a value
/// that is not a Unicode scalar value reads as U+FFFD.
pub fn read_notes<S: Source>(r: &Reader<S>, id: usize) -> io::Result<Vec<Note>> {
    let c = r
        .channels()
        .get(id)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "no such channel"))?;
    if c.kind != Kind::Numeric || !c.is_text() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("{:?} is not a text channel", c.name),
        ));
    }
    let Some((a, b)) = r.span() else {
        return Ok(vec![]);
    };
    let (t, v) = r.read(id, a, b)?;
    Ok(decode(&t, &v))
}

pub(crate) fn decode(t: &[f64], v: &[f64]) -> Vec<Note> {
    let mut out = vec![];
    let mut text = String::new();
    let mut at: Option<f64> = None;
    for (&time, &x) in t.iter().zip(v) {
        // A new time without a closing 0 drops the unfinished text.
        if at.is_some_and(|p| p.to_bits() != time.to_bits()) {
            text.clear();
        }
        at = Some(time);
        if x == 0.0 {
            out.push(Note {
                time,
                text: std::mem::take(&mut text),
            });
            at = None;
            continue;
        }
        let ch = if x.fract() == 0.0 && (1.0..=u32::MAX as f64).contains(&x) {
            char::from_u32(x as u32)
        } else {
            None
        };
        text.push(ch.unwrap_or('\u{FFFD}'));
    }
    out
}

/// The samples of one text: its code points and a closing 0. Fails on an empty text or one holding U+0000.
pub fn encode_note(text: &str) -> io::Result<Vec<f64>> {
    if text.is_empty() || text.contains('\0') {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "a note must not be empty or contain U+0000",
        ));
    }
    Ok(text.chars().map(|c| c as u32 as f64).chain([0.0]).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip_and_damage() {
        let mut v = encode_note("çok iyi 🚗").unwrap();
        v.extend(encode_note("b").unwrap());
        let mut t = vec![2.0; v.len()];
        // An unfinished text at a later time, as in a file cut short.
        t.extend([3.0, 3.0]);
        v.extend([65.0, 66.0]);
        let n = decode(&t, &v);
        assert_eq!(n.len(), 2);
        assert_eq!(n[0].text, "çok iyi 🚗");
        assert_eq!(n[1].text, "b");
        assert_eq!(
            decode(&[1.0, 1.0, 1.0], &[0xD800 as f64, 1.5, 0.0])[0].text,
            "\u{FFFD}\u{FFFD}"
        );
        assert!(encode_note("").is_err() && encode_note("a\0").is_err());
    }
}
