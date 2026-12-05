//! Copies of NetHook messages without what identifies the account or the
//! machine, for dumps meant to be shared: IP addresses, tokens, tickets,
//! passwords and codes, keys, the machine ID and name, the account name and
//! email, and optionally Steam IDs.
//!
//! Protobuf messages are decoded with their type, the sensitive fields
//! replaced (strings with `<redacted>`, bytes emptied, numbers zeroed,
//! messages and lists cleared) and encoded again, headers too, and `Multi`
//! messages one by one. Fields are chosen by name, so new fields with the
//! usual names are covered. A message whose body type isn't known can't be
//! checked and is refused. The game coordinator's payloads inside
//! `ClientToGC`/`ClientFromGC` are kept as they are: they are game data, and
//! their types are per game.

use bytes::Bytes;
use prost::Message;
use prost_reflect::{DynamicMessage, FieldDescriptor, Kind, MessageDescriptor, Value};
use steamwire::messages::{generated, split_multi_raw, Header, Packet};
use steamwire::protos::steam::{CMsgMulti, CMsgProtoBufHeader};
use steamwire::{EMsg, SteamId};

use super::Analyzer;

/// What [`Analyzer::redact`] removes besides what always goes.
#[derive(Clone, Copy, Debug, Default)]
pub struct RedactOptions {
    /// Also zero Steam IDs, account IDs and session IDs.
    pub steam_ids: bool,
}

/// Name fragments of the fields that are always redacted.
const SENSITIVE: &[&str] = &[
    "token",
    "ticket",
    "password",
    "secret",
    "nonce",
    "session_key",
    "sessionkey",
    "machine_id",
    "machine_name",
    "sentry",
    "account_name",
    "email",
    "auth_code",
    "two_factor_code",
    "guard_data",
    "cookie",
    "signature",
    "private_key",
    "login_key",
    "webui_auth_key",
    "otp",
];

/// Whether a field with this name is an IP address.
fn is_ip(name: &str) -> bool {
    name == "ip" || name.ends_with("_ip") || name.starts_with("ip_") || name.contains("ip_address")
}

fn is_steam_id(name: &str) -> bool {
    ["steamid", "steam_id", "accountid", "account_id", "sessionid", "session_id"].iter().any(|n| name.contains(n))
}

fn is_sensitive(name: &str, options: RedactOptions) -> bool {
    let name = name.to_ascii_lowercase();
    is_ip(&name) || SENSITIVE.iter().any(|s| name.contains(s)) || (options.steam_ids && is_steam_id(&name))
}

/// What a redacted field is set to.
fn redacted(field: &FieldDescriptor) -> Value {
    if field.is_list() {
        return Value::List(Vec::new());
    }
    if field.is_map() {
        return Value::Map(Default::default());
    }
    match field.kind() {
        Kind::String => Value::String("<redacted>".into()),
        Kind::Bytes => Value::Bytes(Bytes::new()),
        Kind::Message(desc) => Value::Message(DynamicMessage::new(desc)),
        Kind::Enum(e) => Value::EnumNumber(e.default_value().number()),
        _ => field.kind().default_value(),
    }
}

fn redact_message(message: &mut DynamicMessage, options: RedactOptions) {
    let fields: Vec<FieldDescriptor> = message.fields().map(|(field, _)| field).collect();
    for field in fields {
        if is_sensitive(field.name(), options) {
            message.set_field(&field, redacted(&field));
            continue;
        }
        match message.get_field_mut(&field) {
            Value::Message(inner) => redact_message(inner, options),
            Value::List(items) => {
                for item in items {
                    if let Value::Message(inner) = item {
                        redact_message(inner, options);
                    }
                }
            }
            Value::Map(map) => {
                for value in map.values_mut() {
                    if let Value::Message(inner) = value {
                        redact_message(inner, options);
                    }
                }
            }
            _ => {}
        }
    }
}

fn redact_encoded(desc: &MessageDescriptor, data: &[u8], options: RedactOptions) -> Result<Vec<u8>, String> {
    let mut message = DynamicMessage::decode(desc.clone(), data).map_err(|e| format!("not a {}: {e}", desc.name()))?;
    redact_message(&mut message, options);
    Ok(message.encode_to_vec())
}

impl Analyzer {
    /// `data`, a whole message as in a dump file, without what identifies the
    /// account or the machine; an error if it can't be checked (a body of an
    /// unknown type, or one that doesn't decode).
    pub fn redact(&self, data: &[u8], options: RedactOptions) -> Result<Vec<u8>, String> {
        let packet = Packet::parse(Bytes::copy_from_slice(data)).map_err(|e| format!("unparseable: {e}"))?;
        Ok(self.redact_packet(&packet, options)?.encode())
    }

    fn redact_packet(&self, packet: &Packet, options: RedactOptions) -> Result<Packet, String> {
        let header = match &packet.header {
            Header::Plain(h) => Header::Plain(*h),
            Header::Extended(h) => {
                let mut h = *h;
                if options.steam_ids {
                    h.steam_id = SteamId::from_u64(0);
                    h.session_id = 0;
                }
                Header::Extended(h)
            }
            Header::Proto(h) => {
                let desc = self.steam.get_message_by_name("CMsgProtoBufHeader").expect("known type");
                let data = redact_encoded(&desc, &h.encode_to_vec(), options)?;
                Header::Proto(Box::new(CMsgProtoBufHeader::decode(&data[..]).map_err(|e| e.to_string())?))
            }
        };
        let body = self.redact_body(packet, options)?;
        Ok(Packet { emsg: packet.emsg, header, body: body.into() })
    }

    fn redact_body(&self, packet: &Packet, options: RedactOptions) -> Result<Vec<u8>, String> {
        let body = &packet.body[..];
        let job_name = match &packet.header {
            Header::Proto(h) => h.target_job_name.clone().unwrap_or_default(),
            _ => String::new(),
        };
        match packet.emsg {
            EMsg::Multi => {
                let mut joined = Vec::new();
                for inner in split_multi_raw(packet).map_err(|e| format!("Multi: {e}"))? {
                    let inner = self.redact(&inner, options).map_err(|e| format!("in a Multi: {e}"))?;
                    joined.extend_from_slice(&(inner.len() as u32).to_le_bytes());
                    joined.extend_from_slice(&inner);
                }
                return Ok(CMsgMulti { size_unzipped: Some(0), message_body: Some(joined) }.encode_to_vec());
            }
            EMsg::ServiceMethod
            | EMsg::ServiceMethodSendToClient
            | EMsg::ServiceMethodCallFromClient
            | EMsg::ServiceMethodCallFromClientNonAuthed
            | EMsg::ServiceMethodResponse => {
                let response = packet.emsg == EMsg::ServiceMethodResponse;
                let desc = self
                    .service_method_type(&job_name, response)
                    .ok_or(format!("unknown service method {job_name:?}"))?;
                return redact_encoded(&desc, body, options);
            }
            EMsg::ClientServiceMethodLegacy => {
                let desc = self.steam.get_message_by_name("CMsgClientServiceMethodLegacy").expect("known type");
                let mut message = DynamicMessage::decode(desc, body).map_err(|e| e.to_string())?;
                let name = message.get_field_by_name("method_name").and_then(|v| v.as_str().map(str::to_owned));
                let inner = message.get_field_by_name("serialized_method").and_then(|v| v.as_bytes().cloned());
                if let (Some(name), Some(inner)) = (name, inner) {
                    let method = self.service_method_type(&name, false).ok_or(format!("unknown method {name:?}"))?;
                    let inner = redact_encoded(&method, &inner, options)?;
                    message.set_field_by_name("serialized_method", Value::Bytes(inner.into()));
                }
                redact_message(&mut message, options);
                return Ok(message.encode_to_vec());
            }
            _ => {}
        }
        if matches!(packet.header, Header::Proto(_)) {
            let desc = self.body_type(packet.emsg).ok_or(format!("unknown body type of {}", packet.emsg))?;
            return redact_encoded(&desc, body, options);
        }
        // the struct messages: the session key the client chose, encrypted
        // for Steam, is the only secret among those still sent
        if packet.emsg == EMsg::ChannelEncryptResponse {
            if let Some((_, Ok((_, used)))) = generated::describe_body(packet.emsg, body) {
                let mut body = body.to_vec();
                body[used..].fill(0);
                return Ok(body);
            }
        }
        Ok(body.to_vec())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn field_names() {
        let options = RedactOptions::default();
        for name in [
            "public_ip",
            "obfuscated_private_ip",
            "deprecated_obfustucated_private_ip",
            "ip",
            "ip_country_code",
            "access_token",
            "refresh_token",
            "machine_id",
            "password",
            "two_factor_code",
            "sha_sentryfile",
            "account_name",
            "email_address",
            "steam2_auth_ticket",
        ] {
            assert!(is_sensitive(name, options), "{name}");
        }
        for name in ["appid", "client_os_type", "protocol_version", "chat_mode", "shipping", "steamid"] {
            assert!(!is_sensitive(name, options), "{name}");
        }
        assert!(is_sensitive("steamid", RedactOptions { steam_ids: true }));
        assert!(is_sensitive("client_sessionid", RedactOptions { steam_ids: true }));
    }
}
