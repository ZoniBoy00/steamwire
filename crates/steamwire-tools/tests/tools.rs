use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Command;

use bytes::Bytes;
use prost::Message;
use prost_types::FileDescriptorProto;
use steamwire::messages::{Header, MsgHdr, Packet};
use steamwire::protos::steam::{CMsgClientHeartBeat, CMsgClientLogon, CMsgMulti, CPlayerGetGameBadgeLevelsRequest};
use steamwire::{EMsg, JobId, NetHookListener, NetworkListener, ProtoMsg};
use steamwire_tools::nethook::{Analyzer, Direction, Dump};
use steamwire_tools::protodump;

fn temp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("steamwire-tools-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// Writes a dump with the listener the client uses, then reads it back.
#[test]
fn nethook_dump_round_trip() {
    let dir = temp_dir("nethook");
    let listener = NetHookListener::with_directory(&dir).unwrap();

    let plain = Packet {
        emsg: EMsg::ChannelEncryptResult,
        header: Header::Plain(MsgHdr { target_job: JobId::NONE, source_job: JobId::NONE }),
        body: Bytes::from_static(&[1, 0, 0, 0]),
    };
    listener.on_incoming(plain.emsg, &plain.encode());

    let logon = ProtoMsg::new(
        EMsg::ClientLogon,
        CMsgClientLogon { account_name: Some("someone".into()), protocol_version: Some(65581), ..Default::default() },
    );
    listener.on_outgoing(EMsg::ClientLogon, &logon.encode());

    let mut service =
        ProtoMsg::new(EMsg::ServiceMethodCallFromClient, CPlayerGetGameBadgeLevelsRequest { appid: Some(440) });
    service.header.target_job_name = Some("Player.GetGameBadgeLevels#1".into());
    listener.on_outgoing(EMsg::ServiceMethodCallFromClient, &service.encode());

    let heartbeat = ProtoMsg::new(EMsg::ClientHeartBeat, CMsgClientHeartBeat::default()).encode();
    let mut raw = Vec::new();
    for _ in 0..2 {
        raw.extend_from_slice(&(heartbeat.len() as u32).to_le_bytes());
        raw.extend_from_slice(&heartbeat);
    }
    let multi = ProtoMsg::new(EMsg::Multi, CMsgMulti { size_unzipped: Some(0), message_body: Some(raw) });
    listener.on_incoming(EMsg::Multi, &multi.encode());

    let dump = Dump::load(&dir).unwrap();
    let summary: Vec<_> = dump.items.iter().map(|i| (i.sequence, i.direction, i.emsg)).collect();
    assert_eq!(
        summary,
        [
            (1, Direction::In, EMsg::ChannelEncryptResult),
            (2, Direction::Out, EMsg::ClientLogon),
            (3, Direction::Out, EMsg::ServiceMethodCallFromClient),
            (4, Direction::In, EMsg::Multi),
        ]
    );

    let analyzer = Analyzer::new();
    let trees: Vec<_> = dump.items.iter().map(|i| analyzer.message(&i.read().unwrap())).collect();

    assert!(trees[0].find("Body: MsgChannelEncryptResult").is_some(), "{}", trees[0]);
    assert!(trees[0].find("result: EResult::OK").is_some(), "{}", trees[0]);

    assert!(trees[1].find("Body: CMsgClientLogon").is_some(), "{}", trees[1]);
    assert!(trees[1].find("account_name: \"someone\"").is_some(), "{}", trees[1]);

    let body = trees[2].find("Body: CPlayer_GetGameBadgeLevels_Request").expect("service body");
    assert_eq!(body.children[0].label, "appid: 440");

    let messages = trees[3].find("Messages (2)").expect("unpacked multi");
    assert!(messages.children.iter().all(|m| m.label.starts_with("ClientHeartBeat")), "{}", trees[3]);

    std::fs::remove_dir_all(&dir).unwrap();
}

/// The files of a serialized `FileDescriptorSet`, as serialized (decoding
/// with prost would drop custom options).
fn raw_files(set: &[u8]) -> Vec<(String, Vec<u8>)> {
    fn varint(data: &[u8], pos: &mut usize) -> usize {
        let mut value = 0usize;
        for shift in (0..).step_by(7) {
            let b = data[*pos];
            *pos += 1;
            value |= ((b & 0x7F) as usize) << shift;
            if b & 0x80 == 0 {
                break;
            }
        }
        value
    }
    let mut files = Vec::new();
    let mut pos = 0;
    while pos < set.len() {
        assert_eq!(varint(set, &mut pos), (1 << 3) | 2, "FileDescriptorSet.file");
        let len = varint(set, &mut pos);
        let raw = set[pos..pos + len].to_vec();
        pos += len;
        files.push((FileDescriptorProto::decode(&raw[..]).unwrap().name().to_owned(), raw));
    }
    files
}

fn protoc(include: &[&Path], files: &[&str], out: &Path) -> Vec<(String, Vec<u8>)> {
    let protoc = protoc_bin_vendored::protoc_bin_path().unwrap();
    let mut cmd = Command::new(protoc);
    for dir in include {
        cmd.arg(format!("-I{}", dir.display()));
    }
    cmd.arg(format!("-I{}", protoc_bin_vendored::include_path().unwrap().display()));
    cmd.arg("--include_imports").arg(format!("--descriptor_set_out={}", out.display()));
    cmd.args(files);
    let status = cmd.output().unwrap();
    assert!(status.status.success(), "protoc failed: {}", String::from_utf8_lossy(&status.stderr));
    raw_files(&std::fs::read(out).unwrap())
}

/// Dumps descriptors hidden in a fake binary, writes them as `.proto`,
/// recompiles the output with protoc and checks nothing changed.
#[test]
fn protodump_round_trip() {
    let protos = Path::new(env!("CARGO_MANIFEST_DIR")).join("../steamwire/proto/steam");
    let dir = temp_dir("protodump");
    // Custom options, services, enums, nested types and imports.
    let files = [
        "steammessages_base.proto",
        "steammessages_unified_base.steamclient.proto",
        "steammessages_player.steamclient.proto",
        "steammessages_clientserver_login.proto",
        "enums.proto",
    ];
    let original = protoc(&[&protos], &files, &dir.join("original.pb"));

    // A "binary": descriptors with junk around them, some of it looking
    // like the start of a descriptor.
    let mut binary = b"MZ\x90\x00junk\x0a\x05x.pro".to_vec();
    for (_, raw) in &original {
        binary.extend_from_slice(&[0x0A, 0x02, 0xFF, 0xFF, 0, 0, 0]);
        binary.extend_from_slice(raw);
        binary.extend_from_slice(b"\0\0padding\0");
    }
    let found = protodump::scan(&binary);
    let names: Vec<_> = found.iter().map(|f| f.proto.name().to_owned()).collect();
    let expected: Vec<_> = original.iter().map(|(name, _)| name.clone()).collect();
    assert_eq!(names, expected);

    let collected = protodump::build_pool(found);
    assert!(collected.failed.is_empty(), "{:?}", collected.failed);
    let out = dir.join("out");
    for name in &collected.files {
        let path = out.join(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let text = protodump::render_file(&collected.pool.get_file_by_name(name).unwrap());
        std::fs::File::create(&path).unwrap().write_all(text.as_bytes()).unwrap();
    }

    let rebuilt = protoc(&[&out], &files, &dir.join("rebuilt.pb"));
    // protoc writes no source info here, so the bytes must match exactly,
    // custom options included.
    let user_files = |set: Vec<(String, Vec<u8>)>| -> Vec<(String, Vec<u8>)> {
        let mut files: Vec<_> = set.into_iter().filter(|(name, _)| !name.starts_with("google/")).collect();
        files.sort();
        files
    };
    let (before, after) = (user_files(original), user_files(rebuilt));
    assert_eq!(before.len(), files.len());
    assert_eq!(after.len(), files.len());
    for ((name, a), (_, b)) in before.iter().zip(&after) {
        if a != b {
            let (a, b) = (FileDescriptorProto::decode(&a[..]).unwrap(), FileDescriptorProto::decode(&b[..]).unwrap());
            panic!("{name} changed in the round trip (decoded equal: {})", a == b);
        }
    }
    std::fs::remove_dir_all(&dir).unwrap();
}

/// Real `ClientPICSProductInfoResponse` captures from steamwire's fixtures.
#[test]
fn nethook_pics_captures() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../steamwire/tests/data/pics");
    let dump = Dump::load(&dir).unwrap();
    assert_eq!(dump.items.len(), 3);
    let analyzer = Analyzer::new();
    let tree = analyzer.message(&dump.items[1].read().unwrap());
    assert!(tree.find("Body: CMsgClientPICSProductInfoResponse").is_some(), "{tree}");
    // The app's buffer is text KeyValues, shown as a tree.
    let buffer = tree.find("buffer: KeyValues").expect("parsed buffer");
    assert!(buffer.find("\"name\": \"Spacewar\"").is_some(), "{buffer}");
}

/// A dump with what must not be shared, redacted: everything still decodes,
/// and nothing sensitive is left, in Multi messages too.
#[test]
fn nethook_redaction() {
    use steamwire::protos::steam::{c_msg_ip_address, CMsgClientLogonResponse, CMsgIpAddress};
    use steamwire_tools::nethook::RedactOptions;

    let dir = temp_dir("redact-in");
    let out = temp_dir("redact-out");
    let listener = NetHookListener::with_directory(&dir).unwrap();
    let ip = |v4: u32| Some(CMsgIpAddress { ip: Some(c_msg_ip_address::Ip::V4(v4)) });

    let mut logon = ProtoMsg::new(
        EMsg::ClientLogon,
        CMsgClientLogon {
            account_name: Some("someone".into()),
            password: Some("hunter2".into()),
            access_token: Some("eyJ.secret.token".into()),
            machine_id: Some(b"MACHINEID".to_vec()),
            machine_name: Some("DESKTOP-NAME".into()),
            public_ip: ip(0x0a0b0c0d),
            protocol_version: Some(65581),
            ..Default::default()
        },
    );
    logon.header.steamid = Some(76561198000000001);
    listener.on_outgoing(EMsg::ClientLogon, &logon.encode());

    let response = ProtoMsg::new(
        EMsg::ClientLogOnResponse,
        CMsgClientLogonResponse {
            eresult: Some(1),
            public_ip: ip(0x0a0b0c0d),
            ip_country_code: Some("FI".into()),
            heartbeat_seconds: Some(9),
            ..Default::default()
        },
    )
    .encode();
    let mut raw = (response.len() as u32).to_le_bytes().to_vec();
    raw.extend_from_slice(&response);
    let multi = ProtoMsg::new(EMsg::Multi, CMsgMulti { size_unzipped: Some(0), message_body: Some(raw) });
    listener.on_incoming(EMsg::Multi, &multi.encode());

    // a protobuf message of a type nobody knows can't be checked
    let unknown =
        [&(1u32 | 0x8000_0000).to_le_bytes()[..], &0i32.to_le_bytes(), &[0x0a, 0x03, b'a', b'b', b'c']].concat();
    listener.on_incoming(EMsg(1), &unknown);

    let analyzer = Analyzer::new();
    let dump = Dump::load(&dir).unwrap();
    let options = RedactOptions { steam_ids: true };
    let mut kept = Vec::new();
    for item in &dump.items {
        match analyzer.redact(&item.read().unwrap(), options) {
            Ok(data) => kept.push(data),
            Err(e) => assert_eq!(item.emsg, EMsg(1), "{e}"),
        }
    }
    assert_eq!(kept.len(), 2);
    for data in &kept {
        for secret in [&b"someone"[..], b"hunter2", b"eyJ", b"MACHINEID", b"DESKTOP-NAME", &0x0a0b0c0du32.to_le_bytes()]
        {
            assert!(!data.windows(secret.len()).any(|w| w == secret), "{:?} left", String::from_utf8_lossy(secret));
        }
        assert!(!data.windows(8).any(|w| w == 76561198000000001u64.to_le_bytes()), "Steam ID left");
    }
    let logon = analyzer.message(&kept[0]);
    assert!(logon.find("account_name: \"<redacted>\"").is_some(), "{logon}");
    assert!(logon.find("protocol_version: 65581").is_some(), "{logon}");
    let multi = analyzer.message(&kept[1]);
    assert!(multi.find("heartbeat_seconds: 9").is_some(), "{multi}");
    assert!(multi.find("ip_country_code: \"<redacted>\"").is_some(), "{multi}");

    // the CLI writes the copy, leaving out what it couldn't check
    let status =
        Command::new(env!("CARGO_BIN_EXE_steamwire-tools")).arg("nethook-redact").args([&dir, &out]).output().unwrap();
    assert!(status.status.success(), "{}", String::from_utf8_lossy(&status.stderr));
    assert_eq!(Dump::load(&out).unwrap().items.len(), 2);

    let listing = Command::new(env!("CARGO_BIN_EXE_steamwire-tools"))
        .args(["nethook".as_ref(), out.as_os_str(), "--json".as_ref(), "--emsg".as_ref(), "logon".as_ref()])
        .output()
        .unwrap();
    let json: serde_json::Value = serde_json::from_slice(&listing.stdout).unwrap();
    assert_eq!(json[0]["emsg"], "ClientLogon");
    assert!(json[0]["tree"]["label"].as_str().unwrap().starts_with("ClientLogon"));

    std::fs::remove_dir_all(&dir).unwrap();
    std::fs::remove_dir_all(&out).unwrap();
}
