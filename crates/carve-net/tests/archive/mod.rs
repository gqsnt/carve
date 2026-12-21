//! CRV19 stays a byte-for-byte historical artifact. Its original tests
//! target the archived codec, so this target consumes the vectors as data.
//! The live server must still answer the actual legacy discovery frames.
use carve_net::{PacketKind, RejectReason, decode, reliable::Key, upgrade_reply};
use sha2::{Digest, Sha256};

const ARCHIVE: &str = include_str!("../crv19_envelope.rs");

fn vectors(section: &str, end: &str, tag: &str) -> Vec<Vec<u8>> {
    let source = ARCHIVE
        .split_once(section)
        .unwrap()
        .1
        .split_once(end)
        .unwrap()
        .0;
    source
        .split(tag)
        .skip(1)
        .map(|row| {
            let hex: String = row.split('"').skip(1).step_by(2).collect();
            let (pairs, rest) = hex.as_bytes().as_chunks::<2>();
            assert!(rest.is_empty());
            pairs
                .iter()
                .map(|b| u8::from_str_radix(std::str::from_utf8(b).unwrap(), 16).unwrap())
                .collect()
        })
        .collect()
}

#[test]
fn original_source_all_23_packets_and_13_reliable_keys() {
    assert_eq!(
        format!(
            "{:x}",
            Sha256::digest(ARCHIVE.replace("\r\n", "\n").as_bytes())
        ),
        "4f146aa5335eaa4ee7882374530a8798bcb0a556e7295e0af67bd6a87b6ade3f"
    );
    let packets = vectors("const PACKETS:", "const KEYS:", "PacketKind::");
    let keys = vectors("const KEYS:", "fn unhex", "Key::");
    assert_eq!(packets.len(), 23);
    assert_eq!(keys.len(), 13);
    for (p, kind) in packets.iter().zip(PacketKind::ALL) {
        assert_eq!(p[4], kind as u8);
        if p[3] == 0 {
            assert_eq!(decode(p).unwrap().kind, kind); // includes CRC
        } else {
            assert_eq!(&p[..4], b"CRV\x13");
            assert!(decode(p).is_none());
        }
    }
    for (p, key) in keys.iter().zip(Key::ALL) {
        assert_eq!(&p[..5], b"CRV\x13\x11");
        assert_eq!(p[13], key.tag());
        assert_eq!(
            u32::from_le_bytes(p[18..22].try_into().unwrap()) as usize,
            p.len() - 27
        );
        assert!(decode(p).is_none());
    }
}

#[test]
fn frozen_hello_and_query_get_readable_typed_upgrade() {
    let packets = vectors("const PACKETS:", "const KEYS:", "PacketKind::");
    for i in [0, 9] {
        let p = &packets[i];
        let reply = upgrade_reply(p).unwrap();
        assert!(reply.len() <= p.len());
        let reply = decode(&reply).unwrap();
        assert_eq!(reply.token, 17);
        let rejection = reply.rejection().unwrap();
        assert_eq!(rejection.reason, RejectReason::UpgradeRequired);
        // Original CRV19 decoder reads a one-byte length and plain UTF-8.
        assert_eq!(usize::from(reply.payload[0]), reply.payload.len() - 1);
        assert_eq!(&reply.payload[1..], rejection.text.as_bytes());
        assert!(rejection.text.contains("requires CRV20"));
    }
}
