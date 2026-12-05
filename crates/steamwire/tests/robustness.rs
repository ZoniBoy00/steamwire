//! Parsers of data from the network or the CDN must reject bad input with an
//! error, never panic. Each target gets valid samples, random bytes and
//! mutations of the samples (bit flips, truncation, inserted and overwritten
//! bytes, large length fields). `fuzz/` has the same targets for
//! cargo-fuzz, which searches much further.

use std::panic::{catch_unwind, AssertUnwindSafe};

use steamwire::cdn::{chunk, ChunkData, DepotManifest};
use steamwire::kv::KeyValue;
use steamwire::messages::gc::GcPacket;
use steamwire::messages::{split_multi, Packet, ProtoMsg};
use steamwire::net::udp::UdpPacket;
use steamwire::protos::steam::{CMsgClientHeartBeat, CMsgMulti};
use steamwire::util::compression::{vzip_compress, vzip_decompress, vzip_delta_decompress, zip_decompress};
use steamwire::util::lzma;
use steamwire::{EMsg, SteamId};

/// Fails the test on any single allocation over 256 MiB: a length field
/// from the input must not decide how much memory is reserved.
struct LimitedAllocator;

const ALLOCATION_LIMIT: usize = 256 << 20;

unsafe impl std::alloc::GlobalAlloc for LimitedAllocator {
    unsafe fn alloc(&self, layout: std::alloc::Layout) -> *mut u8 {
        if layout.size() > ALLOCATION_LIMIT {
            // Allocation failure aborts the process, so say where it was.
            eprintln!(
                "allocation of {} bytes at:
{}",
                layout.size(),
                std::backtrace::Backtrace::force_capture()
            );
            return std::ptr::null_mut();
        }
        unsafe { std::alloc::System.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: std::alloc::Layout) {
        unsafe { std::alloc::System.dealloc(ptr, layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: std::alloc::Layout, new_size: usize) -> *mut u8 {
        if new_size > ALLOCATION_LIMIT {
            return std::ptr::null_mut();
        }
        unsafe { std::alloc::System.realloc(ptr, layout, new_size) }
    }
}

#[global_allocator]
static ALLOCATOR: LimitedAllocator = LimitedAllocator;

/// Inputs per target; `STEAMWIRE_ROUNDS` raises it for a longer search.
fn rounds() -> usize {
    std::env::var("STEAMWIRE_ROUNDS").ok().and_then(|r| r.parse().ok()).unwrap_or(3000)
}

struct Lcg(u64);

impl Lcg {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        self.0 >> 33
    }

    fn below(&mut self, n: usize) -> usize {
        (self.next() as usize) % n.max(1)
    }
}

fn mutate(rng: &mut Lcg, sample: &[u8]) -> Vec<u8> {
    let mut data = sample.to_vec();
    for _ in 0..1 + rng.below(4) {
        match rng.below(7) {
            0 if !data.is_empty() => {
                let i = rng.below(data.len());
                data[i] ^= 1 << rng.below(8);
            }
            1 if !data.is_empty() => {
                let i = rng.below(data.len());
                data[i] = rng.next() as u8;
            }
            2 => data.truncate(rng.below(data.len() + 1)),
            3 => {
                let i = rng.below(data.len() + 1);
                data.insert(i, rng.next() as u8);
            }
            4 if data.len() >= 4 => {
                // A length or size field set to something huge.
                let i = rng.below(data.len() - 3);
                let value: u32 = [u32::MAX, 0x7fff_ffff, 0x8000_0000, 1 << 20][rng.below(4)];
                data[i..i + 4].copy_from_slice(&value.to_le_bytes());
            }
            5 if !data.is_empty() => {
                let i = rng.below(data.len());
                data.drain(i..(i + rng.below(16)).min(data.len()));
            }
            _ => data.extend((0..rng.below(16)).map(|_| rng.next() as u8)),
        }
    }
    data
}

/// Feeds `target` the samples, random data and mutations.
fn check(name: &str, samples: &[Vec<u8>], target: impl Fn(&[u8])) {
    let mut rng = Lcg(name.bytes().fold(0, |h, b| h.wrapping_mul(31).wrapping_add(b as u64)));
    let mut inputs: Vec<Vec<u8>> = samples.to_vec();
    inputs.push(Vec::new());
    for round in 0..rounds() {
        let input = if samples.is_empty() || round % 10 == 0 {
            (0..rng.below(256)).map(|_| rng.next() as u8).collect()
        } else {
            let sample = rng.below(samples.len());
            mutate(&mut rng, &samples[sample])
        };
        inputs.push(input);
    }
    for input in inputs {
        if catch_unwind(AssertUnwindSafe(|| target(&input))).is_err() {
            panic!("{name} panicked on {} bytes: {}", input.len(), hex(&input));
        }
    }
}

fn hex(data: &[u8]) -> String {
    data.iter().take(512).map(|b| format!("{b:02x}")).collect()
}

fn fixture(path: &str) -> Vec<u8> {
    std::fs::read(format!("{}/tests/data/{path}", env!("CARGO_MANIFEST_DIR"))).unwrap()
}

#[test]
fn packets() {
    let heartbeat = ProtoMsg::new(EMsg::ClientHeartBeat, CMsgClientHeartBeat::default()).encode();
    let multi = ProtoMsg::new(
        EMsg::Multi,
        CMsgMulti {
            size_unzipped: Some(0),
            message_body: Some([&(heartbeat.len() as u32).to_le_bytes()[..], &heartbeat].concat()),
        },
    )
    .encode();
    let pics = fixture("pics/002_in_8904_k_EMsgClientPICSProductInfoResponse_app480.bin");
    // Found by cargo-fuzz: made the parser reserve gigabytes.
    let oom = vec![
        0x41, 0x2, 0x0, 0xad, 0x0, 0x0, 0x0, 0x0, 0x38, 0x0, 0x8, 0x8, 0x8, 0x8, 0x8, 0x8, 0x8, 0x8, 0x8, 0x8, 0x8,
        0x8, 0x8, 0xff, 0xff, 0xff, 0xff, 0xff, 0xe8, 0xfa, 0xff, 0x32,
    ];
    check("packet", &[oom, heartbeat, multi, pics], |data| {
        if let Ok(packet) = Packet::parse(data.to_vec().into()) {
            let _ = split_multi(&packet);
            let _ = packet.encode();
            let _ = steamwire::messages::generated::describe_body(packet.emsg, &packet.body);
        }
    });
}

#[test]
fn gc_packets() {
    let samples = [vec![0u8; 18], [&[0xff; 8][..], &[0u8; 16]].concat()];
    check("gc", &samples, |data| {
        let _ = GcPacket::parse(0x8000_0000 | 4004, data.to_vec().into());
        let _ = GcPacket::parse(4004, data.to_vec().into());
    });
}

#[test]
fn udp_packets() {
    check("udp", &[], |data| {
        let _ = UdpPacket::parse(data);
    });
}

#[test]
fn key_values() {
    let kv = KeyValue::new_object(
        "root",
        vec![
            KeyValue::new_string("name", "Spacewar"),
            KeyValue::new_object("depots", vec![KeyValue::new_string("481", "x")]),
        ],
    );
    let text = kv.to_text().into_bytes();
    let binary = kv.to_binary();
    check("kv text", &[text, b"\"a\" { \"b\" \"c\" #include \"x\" }".to_vec()], |data| {
        if let Ok(text) = std::str::from_utf8(data) {
            let _ = KeyValue::parse_text(text);
        }
    });
    check("kv binary", &[binary], |data| {
        let _ = KeyValue::parse_binary(data);
        let _ = KeyValue::parse_binary_all(data);
    });
}

#[test]
fn manifests() {
    let samples = [
        fixture("cdn/depot_440_1118032470228587934_decrypted.manifest"),
        fixture("cdn/depot_440_1118032470228587934_v4.manifest"),
    ];
    check("manifest", &samples, |data| {
        if let Ok(mut manifest) = DepotManifest::deserialize(data) {
            let _ = manifest.decrypt_filenames(&[7; 32]);
            let _ = manifest.serialize();
        }
    });
    check("zipped manifest", &[fixture("cdn/depot_440_1118032470228587934.manifest")], |data| {
        let _ = zip_decompress(data, true);
    });
}

#[test]
fn compression() {
    let samples = [vzip_compress(b"hello hello hello hello"), vzip_compress(&[0u8; 300])];
    check("vzip", &samples, |data| {
        let mut out = vec![0u8; 4096];
        let _ = vzip_decompress(data, &mut out, true);
        let _ = vzip_delta_decompress(data, b"source data");
    });
    check("vzip delta", &[fixture("cdn/depot_4_delta.vzd")], |data| {
        let _ = vzip_delta_decompress(data, &[1u8; 2048]);
    });
    let raw = vzip_compress(b"lzma lzma lzma lzma");
    let (props, stream) = (raw[7..12].to_vec(), raw[12..raw.len() - 10].to_vec());
    check("lzma", &[[props, stream].concat()], |data| {
        if data.len() >= 5 {
            let mut out = vec![0u8; 256];
            let _ = lzma::decode(&data[..5], &data[5..], &mut out);
        }
    });
}

#[test]
fn chunks() {
    let info = ChunkData { uncompressed_length: 4096, ..Default::default() };
    check("chunk", &[fixture("cdn/depot_440_chunk_bac8e2657470b2eb70d6ddcd6c07004be8738697.bin")], |data| {
        let mut out = vec![0u8; 4096];
        let _ = chunk::process(&info, data, &mut out, &[3; 32]);
    });
}

#[test]
fn steam_ids() {
    let samples =
        ["[U:1:46143802]", "STEAM_0:0:23071901", "[g:1:4]", "[L:1:4028313011]"].map(|s| s.as_bytes().to_vec());
    check("steam id", &samples, |data| {
        if let Ok(text) = std::str::from_utf8(data) {
            let _ = SteamId::parse_steam2(text);
            let _ = SteamId::parse_steam3(text);
            let _ = text.parse::<SteamId>();
        }
    });
}

#[test]
fn share_codes() {
    let samples =
        ["CSGO-vGqmL-vb2x2-nTQtU-e9dco-qWHzN", "CSGO-aaaaa-aaaaa-aaaaa-aaaaa-aaaaa"].map(|s| s.as_bytes().to_vec());
    check("share code", &samples, |data| {
        if let Ok(text) = std::str::from_utf8(data) {
            if let Ok(code) = text.parse::<steamwire::types::ShareCode>() {
                let _ = code.to_string();
            }
        }
    });
}

#[cfg(feature = "cs2")]
mod cs2 {
    use prost::Message;
    use steamwire::cs2::{InspectLink, InventoryItem, ItemDetails};
    use steamwire::protos::csgo::{c_econ_item_preview_data_block::Sticker, CEconItemPreviewDataBlock};
    use steamwire::protos::csgo::{CsoEconItem, CsoEconItemAttribute};

    use super::check;

    const EMBEDDED: &str = "S76561199323320483A50075495125D1101C4C4FCD4AB10092D31B8143914211829A1FAE3FD125119591141117308191301EA550C1111912E3C111151D12C413E6BAC54D1D29BAD731E191501B92C2C9B6BF92F5411C25B2A731E191501B92C2CEA2B182E5411F7212A731E191501B92C2C4F89C12F549164592A799713611956F4339F";

    #[test]
    fn inspect_links() {
        let samples = [
            format!("steam://rungame/730/76561202255233023/+csgo_econ_action_preview%20{EMBEDDED}"),
            "steam://rungame/730/76561202255233023/+csgo_econ_action_preview%20S76561198084749846A698323590D7935523998312483177".into(),
            "M625254122282020305A6760346663D30614827701953021".into(),
            "+csgo_econ_action_preview 00183C20B803280538E9A3C5DD0340E102C246A0D1".into(),
        ]
        .map(String::into_bytes);
        for sample in &samples {
            assert!(std::str::from_utf8(sample).unwrap().parse::<InspectLink>().is_ok());
        }
        check("inspect link", &samples, |data| {
            let Ok(text) = std::str::from_utf8(data) else { return };
            if let Ok(link) = text.parse::<InspectLink>() {
                let _ = link.to_string();
                let _ = link.asset_id();
                if let InspectLink::Embedded(item) = &link {
                    if let Ok(details) = item.details() {
                        touch_details(&details);
                    }
                }
            }
        });
    }

    fn touch_details(details: &ItemDetails) {
        let _ = (details.item_id(), details.def_index(), details.paint_index(), details.pattern(), details.float());
        let _ = (details.rarity(), details.quality(), details.origin(), details.stat_trak(), details.custom_name());
        let _ = (details.stickers().count(), details.keychains().count(), details.owner());
        let _ = format!("{details:?}");
    }

    #[test]
    fn item_details() {
        let block = CEconItemPreviewDataBlock {
            itemid: Some(50075495125),
            defindex: Some(7),
            paintindex: Some(44),
            paintseed: Some(661),
            paintwear: Some(0.2048f32.to_bits()),
            killeaterscoretype: Some(0),
            killeatervalue: Some(12),
            customnames: vec!["name".into()],
            stickers: vec![Sticker { slot: Some(0), sticker_id: Some(5032), wear: Some(0.5), ..Default::default() }],
            ..Default::default()
        };
        assert!(ItemDetails::from_bytes(&block.encode_to_vec()).is_ok());
        check("item details", &[block.encode_to_vec()], |data| {
            if let Ok(details) = ItemDetails::from_bytes(data) {
                touch_details(&details);
            }
        });
    }

    #[test]
    fn inventory_items() {
        let attribute = |def_index: u32, value: &[u8]| CsoEconItemAttribute {
            def_index: Some(def_index),
            value: None,
            value_bytes: Some(value.to_vec()),
        };
        let item = CsoEconItem {
            id: Some(1),
            account_id: Some(124484118),
            def_index: Some(7),
            inventory: Some(3),
            quality: Some(4),
            rarity: Some(5),
            custom_name: Some("name".into()),
            attribute: vec![
                attribute(6, &44f32.to_le_bytes()),
                attribute(7, &661f32.to_le_bytes()),
                attribute(8, &0.2f32.to_le_bytes()),
                attribute(113, &5032u32.to_le_bytes()),
                attribute(272, &[1, 0, 0, 0]),
            ],
            ..Default::default()
        };
        assert_eq!(InventoryItem::from_bytes(&item.encode_to_vec()).unwrap().paint_index(), Some(44));
        check("inventory item", &[item.encode_to_vec()], |data| {
            if let Ok(item) = InventoryItem::from_bytes(data) {
                let _ = (item.id(), item.def_index(), item.paint_index(), item.pattern(), item.float());
                let _ = (item.quality(), item.rarity(), item.origin(), item.quantity(), item.stat_trak());
                let _ = (item.custom_name(), item.stickers().count(), item.tradable_after(), item.quest_id());
                let _ = (item.storage_unit(), item.storage_unit_count(), item.position(), item.is_new(), item.owner());
                let _ = item.attribute_bytes(6);
            }
        });
    }
}
