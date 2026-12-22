//! Tolerant reading of the JSON written by yt-dlp and by the page script.
//!
//! Two defects would otherwise lose a whole answer because of one odd value:
//! - **fields of an unexpected type** (an integer `id`, a `null` list of subtitles): yt-dlp only
//!   normalizes resolved videos, not "flat" entries. The functions for `deserialize_with` accept
//!   any value and give `None` when it is unusable; [`slots`] and [`items`] skip bad elements;
//! - **text that is not valid JSON**: Python writes bare `NaN`/`Infinity` and lone surrogates
//!   (`"\ud83d"`, an emoji cut in half by the site). [`from_str`] repairs them only after plain
//!   parsing has failed, so a normal answer costs nothing more.

use std::collections::BTreeMap;
use std::fmt;
use std::marker::PhantomData;

use serde::de::value::MapAccessDeserializer;
use serde::de::{DeserializeOwned, IgnoredAny, MapAccess, SeqAccess, Visitor};
use serde::{Deserialize, Deserializer};
use serde_json::Value;

/// Like `serde_json::from_str`, with a second attempt on the repaired text ([`repair`]).
///
/// # Errors
/// The error of plain parsing if there is nothing to repair, otherwise that of the repaired text.
pub(crate) fn from_str<T: DeserializeOwned>(json: &str) -> Result<T, serde_json::Error> {
    serde_json::from_str(json).or_else(|err| match repair(json) {
        Some(repaired) => serde_json::from_str(&repaired),
        None => Err(err),
    })
}

/// Replaces unpaired surrogate escapes with `\ufffd` and, outside strings, `NaN`, `Infinity` and
/// numbers beyond the range of `f64` with `null`. `None` if there is nothing to replace.
fn repair(json: &str) -> Option<String> {
    let bytes = json.as_bytes();
    let mut out = String::new();
    // Everything before `copied` is already in `out`. All cuts are next to ASCII bytes.
    let mut copied = 0;
    let mut pos = 0;
    let mut in_string = false;
    while pos < bytes.len() {
        let (len, replacement) = match bytes[pos] {
            b'"' => {
                in_string = !in_string;
                (1, None)
            }
            b'\\' if in_string => match surrogate(bytes, pos) {
                None => (2, None),
                Some(Surrogate::High) if surrogate(bytes, pos + 6) == Some(Surrogate::Low) => {
                    (12, None)
                }
                Some(_) => (6, Some("\\ufffd")),
            },
            byte if !in_string && is_token_byte(byte) => {
                let len = bytes[pos..]
                    .iter()
                    .take_while(|b| is_token_byte(**b))
                    .count();
                let unusable = json[pos..pos + len]
                    .parse::<f64>()
                    .is_ok_and(|number| !number.is_finite());
                (len, unusable.then_some("null"))
            }
            _ => (1, None),
        };
        if let Some(replacement) = replacement {
            out.push_str(&json[copied..pos]);
            out.push_str(replacement);
            copied = pos + len;
        }
        pos += len;
    }
    if copied == 0 {
        return None;
    }
    out.push_str(&json[copied..]);
    Some(out)
}

/// Characters of numbers and bare words (`-1.5e+3`, `true`, `-Infinity`).
fn is_token_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || matches!(byte, b'+' | b'-' | b'.')
}

#[derive(Debug, PartialEq, Eq)]
enum Surrogate {
    High,
    Low,
}

/// The surrogate written as a `\uXXXX` escape at `pos`, if there is one.
fn surrogate(bytes: &[u8], pos: usize) -> Option<Surrogate> {
    let [b'\\', b'u', b'd' | b'D', kind, a, b] = bytes.get(pos..pos + 6)? else {
        return None;
    };
    if !a.is_ascii_hexdigit() || !b.is_ascii_hexdigit() {
        return None;
    }
    match kind.to_ascii_lowercase() {
        b'8' | b'9' | b'a' | b'b' => Some(Surrogate::High),
        b'c'..=b'f' => Some(Surrogate::Low),
        _ => None,
    }
}

/// Text of a JSON value: strings as they are, numbers in decimal form, `None` for the rest.
pub(crate) fn value_text(value: &Value) -> Option<String> {
    match value {
        Value::String(text) => Some(text.clone()),
        Value::Number(number) => Some(number.to_string()),
        _ => None,
    }
}

/// A JSON scalar; arrays and objects are read and dropped.
enum Scalar {
    Bool(bool),
    Number(f64, String),
    Text(String),
    Other,
}

impl<'de> Deserialize<'de> for Scalar {
    fn deserialize<D: Deserializer<'de>>(de: D) -> Result<Self, D::Error> {
        struct ScalarVisitor;

        #[allow(
            clippy::cast_precision_loss,
            reason = "integers beyond 2^53 are not meaningful in the fields read as numbers"
        )]
        impl<'de> Visitor<'de> for ScalarVisitor {
            type Value = Scalar;

            fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
                f.write_str("any JSON value")
            }
            fn visit_bool<E>(self, v: bool) -> Result<Scalar, E> {
                Ok(Scalar::Bool(v))
            }
            fn visit_i64<E>(self, v: i64) -> Result<Scalar, E> {
                Ok(Scalar::Number(v as f64, v.to_string()))
            }
            fn visit_u64<E>(self, v: u64) -> Result<Scalar, E> {
                Ok(Scalar::Number(v as f64, v.to_string()))
            }
            fn visit_f64<E>(self, v: f64) -> Result<Scalar, E> {
                Ok(Scalar::Number(v, v.to_string()))
            }
            fn visit_str<E>(self, v: &str) -> Result<Scalar, E> {
                Ok(Scalar::Text(v.to_owned()))
            }
            fn visit_string<E>(self, v: String) -> Result<Scalar, E> {
                Ok(Scalar::Text(v))
            }
            fn visit_unit<E>(self) -> Result<Scalar, E> {
                Ok(Scalar::Other)
            }
            fn visit_seq<A: SeqAccess<'de>>(self, seq: A) -> Result<Scalar, A::Error> {
                IgnoredAny.visit_seq(seq).map(|_| Scalar::Other)
            }
            fn visit_map<A: MapAccess<'de>>(self, map: A) -> Result<Scalar, A::Error> {
                IgnoredAny.visit_map(map).map(|_| Scalar::Other)
            }
        }

        de.deserialize_any(ScalarVisitor)
    }
}

/// Text from a string or a number.
pub(crate) fn text<'de, D: Deserializer<'de>>(de: D) -> Result<Option<String>, D::Error> {
    Ok(match Scalar::deserialize(de)? {
        Scalar::Text(text) | Scalar::Number(_, text) => Some(text),
        Scalar::Bool(_) | Scalar::Other => None,
    })
}

/// Like [`text`], for a field that is not optional: unusable values become an empty string.
pub(crate) fn text_or_empty<'de, D: Deserializer<'de>>(de: D) -> Result<String, D::Error> {
    text(de).map(Option::unwrap_or_default)
}

/// Finite number from a number or from a string that contains one.
pub(crate) fn number<'de, D: Deserializer<'de>>(de: D) -> Result<Option<f64>, D::Error> {
    let number = match Scalar::deserialize(de)? {
        Scalar::Number(number, _) => Some(number),
        Scalar::Text(text) => text.trim().parse().ok(),
        Scalar::Bool(_) | Scalar::Other => None,
    };
    Ok(number.filter(|n: &f64| n.is_finite()))
}

/// Like [`number`], for a field that is not optional: unusable values become 0.
pub(crate) fn number_or_zero<'de, D: Deserializer<'de>>(de: D) -> Result<f64, D::Error> {
    number(de).map(Option::unwrap_or_default)
}

pub(crate) fn boolean<'de, D: Deserializer<'de>>(de: D) -> Result<Option<bool>, D::Error> {
    Ok(match Scalar::deserialize(de)? {
        Scalar::Bool(value) => Some(value),
        _ => None,
    })
}

/// An element that must be an object; anything else is `None`.
struct Slot<T>(Option<T>);

impl<'de, T: Deserialize<'de>> Deserialize<'de> for Slot<T> {
    fn deserialize<D: Deserializer<'de>>(de: D) -> Result<Self, D::Error> {
        struct SlotVisitor<T>(PhantomData<T>);

        impl<'de, T: Deserialize<'de>> Visitor<'de> for SlotVisitor<T> {
            type Value = Slot<T>;

            fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
                f.write_str("any JSON value")
            }
            fn visit_bool<E>(self, _: bool) -> Result<Slot<T>, E> {
                Ok(Slot(None))
            }
            fn visit_i64<E>(self, _: i64) -> Result<Slot<T>, E> {
                Ok(Slot(None))
            }
            fn visit_u64<E>(self, _: u64) -> Result<Slot<T>, E> {
                Ok(Slot(None))
            }
            fn visit_f64<E>(self, _: f64) -> Result<Slot<T>, E> {
                Ok(Slot(None))
            }
            fn visit_str<E>(self, _: &str) -> Result<Slot<T>, E> {
                Ok(Slot(None))
            }
            fn visit_unit<E>(self) -> Result<Slot<T>, E> {
                Ok(Slot(None))
            }
            fn visit_seq<A: SeqAccess<'de>>(self, seq: A) -> Result<Slot<T>, A::Error> {
                IgnoredAny.visit_seq(seq).map(|_| Slot(None))
            }
            fn visit_map<A: MapAccess<'de>>(self, map: A) -> Result<Slot<T>, A::Error> {
                T::deserialize(MapAccessDeserializer::new(map)).map(|item| Slot(Some(item)))
            }
        }

        de.deserialize_any(SlotVisitor(PhantomData))
    }
}

/// A list; `None` for any other value.
struct Slots<T>(Option<Vec<Option<T>>>);

impl<'de, T: Deserialize<'de>> Deserialize<'de> for Slots<T> {
    fn deserialize<D: Deserializer<'de>>(de: D) -> Result<Self, D::Error> {
        struct SlotsVisitor<T>(PhantomData<T>);

        impl<'de, T: Deserialize<'de>> Visitor<'de> for SlotsVisitor<T> {
            type Value = Slots<T>;

            fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
                f.write_str("any JSON value")
            }
            fn visit_bool<E>(self, _: bool) -> Result<Slots<T>, E> {
                Ok(Slots(None))
            }
            fn visit_i64<E>(self, _: i64) -> Result<Slots<T>, E> {
                Ok(Slots(None))
            }
            fn visit_u64<E>(self, _: u64) -> Result<Slots<T>, E> {
                Ok(Slots(None))
            }
            fn visit_f64<E>(self, _: f64) -> Result<Slots<T>, E> {
                Ok(Slots(None))
            }
            fn visit_str<E>(self, _: &str) -> Result<Slots<T>, E> {
                Ok(Slots(None))
            }
            fn visit_unit<E>(self) -> Result<Slots<T>, E> {
                Ok(Slots(None))
            }
            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Slots<T>, A::Error> {
                let mut slots = Vec::new();
                while let Some(Slot(item)) = seq.next_element()? {
                    slots.push(item);
                }
                Ok(Slots(Some(slots)))
            }
            fn visit_map<A: MapAccess<'de>>(self, map: A) -> Result<Slots<T>, A::Error> {
                IgnoredAny.visit_map(map).map(|_| Slots(None))
            }
        }

        de.deserialize_any(SlotsVisitor(PhantomData))
    }
}

/// List of objects that keeps the positions: an element that is not an object is `None`.
pub(crate) fn slots<'de, D: Deserializer<'de>, T: Deserialize<'de>>(
    de: D,
) -> Result<Option<Vec<Option<T>>>, D::Error> {
    Slots::deserialize(de).map(|slots| slots.0)
}

/// List of objects without the elements that are not objects; empty for any other value.
pub(crate) fn items<'de, D: Deserializer<'de>, T: Deserialize<'de>>(
    de: D,
) -> Result<Vec<T>, D::Error> {
    slots(de).map(|slots| slots.into_iter().flatten().flatten().collect())
}

/// Lists by key ([`items`]); empty for a value that is not an object.
pub(crate) fn lists<'de, D: Deserializer<'de>, T: Deserialize<'de>>(
    de: D,
) -> Result<BTreeMap<String, Vec<T>>, D::Error> {
    #[derive(Deserialize)]
    #[serde(transparent, bound = "T: Deserialize<'de>")]
    struct Lists<T>(BTreeMap<String, Slots<T>>);

    let lists: Option<Lists<T>> = Slot::deserialize(de)?.0;
    Ok(lists
        .map(|lists| lists.0)
        .unwrap_or_default()
        .into_iter()
        .map(|(key, slots)| (key, slots.0.into_iter().flatten().flatten().collect()))
        .collect())
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn valid_text_is_not_touched() {
        for json in [
            r#"{"a": "NaN \\ud83d \" Infinity", "b": [1.5e3, true, null, -2]}"#,
            r#"{"emoji": "\ud83d\ude00 \uD83D\uDE00 è 😀"}"#,
            "not json",
            "",
            "\"\\",
            r#""\u"#,
            r#""\ud8"#,
        ] {
            assert_eq!(repair(json), None, "{json}");
        }
    }

    #[test]
    fn lone_surrogates_become_the_replacement_character() {
        for (json, expected) in [
            (r#""cut \ud83d""#, "cut \u{fffd}"),
            (r#""\ude00 low""#, "\u{fffd} low"),
            (r#""\ud83d\ud83d\ude00""#, "\u{fffd}\u{1f600}"),
            (r#""\ud83dx\ude00""#, "\u{fffd}x\u{fffd}"),
            (r#""\ud83d\n\\ud83d è""#, "\u{fffd}\n\\ud83d è"),
        ] {
            assert_eq!(from_str::<String>(json).unwrap(), expected, "{json}");
        }
    }

    #[test]
    fn numbers_that_json_does_not_have_become_null() {
        let value: Value =
            from_str(r#"{"a":NaN,"b":[Infinity,-Infinity,1e999,-1e999,2],"c":"NaN"}"#).unwrap();
        assert_eq!(
            value,
            serde_json::json!({"a": null, "b": [null, null, null, null, 2], "c": "NaN"})
        );
    }

    #[test]
    fn text_beyond_repair_is_an_error() {
        for json in ["{not json", r#"{"a": NaN"#, r#"{"a": "\ud83d"#, ""] {
            assert!(from_str::<Value>(json).is_err(), "{json}");
        }
    }

    #[derive(Debug, Default, PartialEq, Deserialize)]
    #[serde(default)]
    struct Sample {
        #[serde(deserialize_with = "text")]
        text: Option<String>,
        #[serde(deserialize_with = "number")]
        number: Option<f64>,
        #[serde(deserialize_with = "boolean")]
        boolean: Option<bool>,
        #[serde(deserialize_with = "slots")]
        slots: Option<Vec<Option<Sample>>>,
        #[serde(deserialize_with = "lists")]
        lists: BTreeMap<String, Vec<Sample>>,
    }

    /// Every field accepts every kind of value.
    #[test]
    fn no_value_is_an_error() {
        for value in [
            "null",
            "true",
            "-1",
            "18446744073709551615",
            "1.5",
            r#""x""#,
            r#"[1,[2],{"a":3}]"#,
            r#"{"a":[1],"b":{}}"#,
        ] {
            for field in ["text", "number", "boolean", "slots", "lists"] {
                let json = format!(r#"{{"{field}":{value},"text2":1}}"#);
                assert!(from_str::<Sample>(&json).is_ok(), "{json}");
            }
        }
    }

    #[test]
    fn usable_values_are_converted() {
        let sample: Sample = from_str(
            r#"{"text":22,"number":" 12.5 ","boolean":false,
                "slots":[{"text":"a"},null,7,{"text":["bad"]}],
                "lists":{"it":null,"en":[{"text":"b"},null]}}"#,
        )
        .unwrap();
        assert_eq!(sample.text.as_deref(), Some("22"));
        assert_eq!(sample.number, Some(12.5));
        assert_eq!(sample.boolean, Some(false));
        let slots = sample.slots.unwrap();
        assert_eq!(slots.len(), 4);
        assert_eq!(slots[0].as_ref().unwrap().text.as_deref(), Some("a"));
        assert_eq!((&slots[1], &slots[2]), (&None, &None));
        assert_eq!(slots[3], Some(Sample::default()));
        assert_eq!(sample.lists["it"].len(), 0);
        assert_eq!(sample.lists["en"].len(), 1);
    }
}
