//! CS2 items, inventories and matches as JSON, and the difference between two
//! inventory snapshots: what `steamwire-tools cs2` prints.
//!
//! Fields the game coordinator didn't send are left out rather than `null`.

use std::collections::BTreeMap;
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::{json, Map, Value};
use steamwire::cs2::{Inventory, InventoryItem, ItemDetails, Keychain, MatchInfo, MatchList, StatTrak, Sticker};
use steamwire::SteamId;

/// A float as its shortest decimal form, without `f32` → `f64` noise.
fn float(value: f32) -> Value {
    value.to_string().parse::<f64>().ok().and_then(serde_json::Number::from_f64).map_or(Value::Null, Value::Number)
}

fn unix(time: SystemTime) -> Option<u64> {
    time.duration_since(UNIX_EPOCH).ok().map(|d| d.as_secs())
}

/// An object of the fields that are `Some`.
fn object(fields: impl IntoIterator<Item = (&'static str, Option<Value>)>) -> Value {
    Value::Object(fields.into_iter().filter_map(|(k, v)| Some((k.to_string(), v?))).collect::<Map<_, _>>())
}

fn stat_trak(stat_trak: StatTrak) -> Value {
    json!({ "score_type": stat_trak.score_type, "value": stat_trak.value })
}

fn sticker(sticker: Sticker) -> Value {
    object([
        ("slot", Some(json!(sticker.slot))),
        ("id", Some(json!(sticker.id))),
        ("wear", sticker.wear.map(float)),
        ("scale", sticker.scale.map(float)),
        ("rotation", sticker.rotation.map(float)),
        ("offset_x", sticker.offset_x.map(float)),
        ("offset_y", sticker.offset_y.map(float)),
        ("offset_z", sticker.offset_z.map(float)),
    ])
}

fn keychain(keychain: Keychain) -> Value {
    object([
        ("slot", Some(json!(keychain.slot))),
        ("id", Some(json!(keychain.id))),
        ("pattern", keychain.pattern.map(Value::from)),
        ("offset_x", keychain.offset_x.map(float)),
        ("offset_y", keychain.offset_y.map(float)),
        ("offset_z", keychain.offset_z.map(float)),
        ("highlight_reel", keychain.highlight_reel.map(Value::from)),
        ("wrapped_sticker", keychain.wrapped_sticker.map(Value::from)),
    ])
}

fn steam_id(id: SteamId) -> Value {
    // a string: JavaScript's numbers lose a SteamID64's last digits
    Value::String(id.as_u64().to_string())
}

/// What an inspect link gives: the item's details.
pub fn item_details(details: &ItemDetails) -> Value {
    let stickers: Vec<_> = details.stickers().map(sticker).collect();
    let keychains: Vec<_> = details.keychains().map(keychain).collect();
    object([
        ("item_id", details.item_id().map(|id| Value::String(id.to_string()))),
        ("def_index", Some(json!(details.def_index()))),
        ("paint_index", details.paint_index().map(Value::from)),
        ("pattern", details.pattern().map(Value::from)),
        ("float", details.float().map(float)),
        ("rarity", details.rarity().map(Value::from)),
        ("quality", details.quality().map(Value::from)),
        ("origin", details.origin().map(Value::from)),
        ("stat_trak", details.stat_trak().map(stat_trak)),
        ("custom_name", details.custom_name().map(Value::from)),
        ("stickers", (!stickers.is_empty()).then_some(Value::Array(stickers))),
        ("keychains", (!keychains.is_empty()).then_some(Value::Array(keychains))),
        ("owner", details.owner().map(steam_id)),
    ])
}

/// An item of the account's inventory.
pub fn inventory_item(item: &InventoryItem) -> Value {
    let stickers: Vec<_> = item.stickers().map(sticker).collect();
    object([
        ("id", Some(Value::String(item.id().to_string()))),
        ("def_index", Some(json!(item.def_index()))),
        ("paint_index", item.paint_index().map(Value::from)),
        ("pattern", item.pattern().map(Value::from)),
        ("float", item.float().map(float)),
        ("quality", item.quality().map(Value::from)),
        ("rarity", item.rarity().map(Value::from)),
        ("origin", item.origin().map(Value::from)),
        ("quantity", item.quantity().map(Value::from)),
        ("stat_trak", item.stat_trak().map(stat_trak)),
        ("custom_name", item.custom_name().map(Value::from)),
        ("stickers", (!stickers.is_empty()).then_some(Value::Array(stickers))),
        ("tradable_after", item.tradable_after().and_then(unix).map(Value::from)),
        ("quest_id", item.quest_id().map(Value::from)),
        ("storage_unit", item.storage_unit().map(|id| Value::String(id.to_string()))),
        ("storage_unit_count", item.storage_unit_count().map(Value::from)),
        ("position", item.position().map(Value::from)),
        ("new", item.is_new().then_some(Value::Bool(true))),
    ])
}

/// A snapshot of `owner`'s inventory taken at `taken_at`, for [`diff`].
pub fn inventory(owner: SteamId, taken_at: SystemTime, inventory: &Inventory) -> Value {
    json!({
        "owner": steam_id(owner),
        "taken_at": unix(taken_at),
        "items": inventory.iter().map(inventory_item).collect::<Vec<_>>(),
    })
}

fn match_info(info: MatchInfo<'_>) -> Value {
    let players: Vec<_> = info.players().map(steam_id).collect();
    object([
        ("match_id", info.match_id().map(|id| Value::String(id.to_string()))),
        ("share_code", info.share_code().map(|code| Value::String(code.to_string()))),
        ("time", info.time().and_then(unix).map(Value::from)),
        ("map", info.map().map(Value::from)),
        ("score", info.score().map(|s| json!(s))),
        ("rounds", Some(json!(info.rounds().len()))),
        ("duration", info.duration().map(|d| json!(d.as_secs()))),
        ("demo_url", info.demo_url().map(Value::from)),
        ("players", (!players.is_empty()).then_some(Value::Array(players))),
    ])
}

/// What the game coordinator sent about matches.
pub fn match_list(list: &MatchList) -> Value {
    object([
        ("player", list.player().map(steam_id)),
        ("matches", Some(Value::Array(list.matches().map(match_info).collect()))),
    ])
}

/// What changed between two snapshots made by [`inventory`]: items added,
/// removed, and the fields that changed in those kept (a field that appeared
/// or went away is `null` on the other side). Where an item sits in the
/// inventory (`position`) and whether it's new aren't compared: the game
/// moves items around.
pub fn diff(old: &Value, new: &Value) -> Result<Value, String> {
    fn items(snapshot: &Value, which: &str) -> Result<BTreeMap<String, Map<String, Value>>, String> {
        let items = snapshot["items"].as_array().ok_or(format!("the {which} snapshot has no items"))?;
        items
            .iter()
            .map(|item| {
                let item = item.as_object().ok_or(format!("an item of the {which} snapshot isn't an object"))?;
                let id = item
                    .get("id")
                    .and_then(Value::as_str)
                    .ok_or(format!("an item of the {which} snapshot has no id"))?;
                Ok((id.to_string(), item.clone()))
            })
            .collect()
    }
    const IGNORED: [&str; 2] = ["position", "new"];
    let (old_items, new_items) = (items(old, "old")?, items(new, "new")?);
    let added: Vec<_> =
        new_items.iter().filter(|(id, _)| !old_items.contains_key(*id)).map(|(_, i)| json!(i)).collect();
    let removed: Vec<_> =
        old_items.iter().filter(|(id, _)| !new_items.contains_key(*id)).map(|(_, i)| json!(i)).collect();
    let mut changed = Vec::new();
    for (id, before) in &old_items {
        let Some(after) = new_items.get(id) else { continue };
        let mut fields = Map::new();
        let keys: std::collections::BTreeSet<_> = before.keys().chain(after.keys()).collect();
        for key in keys {
            if IGNORED.contains(&key.as_str()) {
                continue;
            }
            let (a, b) = (before.get(key).unwrap_or(&Value::Null), after.get(key).unwrap_or(&Value::Null));
            if a != b {
                fields.insert(key.clone(), json!({ "old": a, "new": b }));
            }
        }
        if !fields.is_empty() {
            changed.push(json!({ "id": id, "def_index": after.get("def_index"), "changes": fields }));
        }
    }
    Ok(json!({
        "old_taken_at": old["taken_at"],
        "new_taken_at": new["taken_at"],
        "added": added,
        "removed": removed,
        "changed": changed,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn floats_keep_their_short_form() {
        assert_eq!(float(0.204_828_55).to_string(), "0.20482855");
        assert_eq!(float(0.5).to_string(), "0.5");
        assert_eq!(float(f32::NAN), Value::Null);
    }

    #[test]
    fn embedded_link_as_json() {
        let link: steamwire::cs2::InspectLink = "00183C20B803280538E9A3C5DD0340E102C246A0D1".parse().unwrap();
        let steamwire::cs2::InspectLink::Embedded(item) = link else { panic!("not embedded") };
        let value = item_details(&item.details().unwrap());
        assert_eq!(value["def_index"], 60);
        assert!(value.get("custom_name").is_none());
        assert!(value["float"].is_number());
    }

    #[test]
    fn diffs_added_removed_and_changed_items() {
        let old = json!({ "taken_at": 1, "items": [
            { "id": "1", "def_index": 7, "custom_name": "a", "position": 1 },
            { "id": "2", "def_index": 9 },
            { "id": "3", "def_index": 1209, "storage_unit_count": 4 },
        ]});
        let new = json!({ "taken_at": 2, "items": [
            { "id": "1", "def_index": 7, "custom_name": "b", "position": 5 },
            { "id": "3", "def_index": 1209, "storage_unit_count": 5, "new": true },
            { "id": "4", "def_index": 60 },
        ]});
        let diff = diff(&old, &new).unwrap();
        assert_eq!(diff["added"], json!([{ "id": "4", "def_index": 60 }]));
        assert_eq!(diff["removed"], json!([{ "id": "2", "def_index": 9 }]));
        assert_eq!(
            diff["changed"],
            json!([
                { "id": "1", "def_index": 7, "changes": { "custom_name": { "old": "a", "new": "b" } } },
                { "id": "3", "def_index": 1209, "changes": { "storage_unit_count": { "old": 4, "new": 5 } } },
            ])
        );
        assert!(super::diff(&json!({}), &new).is_err());
    }
}
