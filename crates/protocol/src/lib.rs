pub mod ai;
pub mod asr;
pub mod audio;
pub mod error;
pub mod session;
pub mod storage;

pub const PROTOCOL_VERSION: u32 = 1;

pub mod seq_serde {
    use serde::{Deserializer, Serializer, de};

    pub fn serialize<S>(val: &u64, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        serializer.serialize_str(&val.to_string())
    }

    pub fn deserialize<'de, D>(deserializer: D) -> Result<u64, D::Error>
    where
        D: Deserializer<'de>,
    {
        struct SeqVisitor;
        impl<'de> de::Visitor<'de> for SeqVisitor {
            type Value = u64;
            fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                f.write_str("a u64 sequence number encoded as decimal string or integer")
            }
            fn visit_u64<E: de::Error>(self, v: u64) -> Result<u64, E> {
                Ok(v)
            }
            fn visit_i64<E: de::Error>(self, v: i64) -> Result<u64, E> {
                u64::try_from(v).map_err(|_| E::custom("negative seq"))
            }
            fn visit_str<E: de::Error>(self, v: &str) -> Result<u64, E> {
                v.parse::<u64>().map_err(E::custom)
            }
        }
        deserializer.deserialize_any(SeqVisitor)
    }
}

pub mod opt_seq_serde {
    use serde::{Deserialize, Deserializer, Serializer, de};

    pub fn serialize<S>(val: &Option<u64>, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        match val {
            Some(v) => serializer.serialize_str(&v.to_string()),
            None => serializer.serialize_none(),
        }
    }

    pub fn deserialize<'de, D>(deserializer: D) -> Result<Option<u64>, D::Error>
    where
        D: Deserializer<'de>,
    {
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Helper {
            Str(String),
            Num(u64),
        }
        let opt = Option::<Helper>::deserialize(deserializer)?;
        match opt {
            None => Ok(None),
            Some(Helper::Num(n)) => Ok(Some(n)),
            Some(Helper::Str(s)) => s.parse::<u64>().map(Some).map_err(de::Error::custom),
        }
    }
}

pub use ai::*;
pub use asr::*;
pub use audio::*;
pub use error::*;
pub use session::*;
pub use storage::*;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wire_event_serializes_seq_as_decimal_string() {
        let ev = WireEvent::Committed {
            session_id: "s1".into(),
            epoch: 2,
            seq: 9007199254740993,
            segment: SegmentRow {
                session_id: "s1".into(),
                segment_id: "g1".into(),
                epoch: 2,
                start_ms: 100,
                end_ms: 1200,
                created_seq: 9007199254740993,
                selected_rev: 1,
                selection_seq: 9007199254740993,
                text: "测试字幕".into(),
                revision_count: 1,
                cut_reason: CutReason::Silence,
                estimated: false,
            },
        };
        let json = serde_json::to_string(&ev).expect("serialize");
        assert!(json.contains("\"type\":\"committed\""));
        assert!(json.contains("\"seq\":\"9007199254740993\""));
        let roundtrip: WireEvent = serde_json::from_str(&json).expect("deserialize");
        match roundtrip {
            WireEvent::Committed { seq, .. } => assert_eq!(seq, 9007199254740993),
            _ => panic!("unexpected variant"),
        }
    }
}
