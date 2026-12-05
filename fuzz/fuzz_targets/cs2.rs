#![no_main]

use libfuzzer_sys::fuzz_target;
use steamwire::cs2::{InspectLink, InventoryItem, ItemDetails};
use steamwire::types::ShareCode;

fuzz_target!(|data: &[u8]| {
    if let Ok(details) = ItemDetails::from_bytes(data) {
        let _ = (details.float(), details.stat_trak(), details.stickers().count(), details.keychains().count());
        let _ = format!("{details:?}");
    }
    if let Ok(item) = InventoryItem::from_bytes(data) {
        let _ = (item.paint_index(), item.pattern(), item.float(), item.stat_trak(), item.custom_name());
        let _ = (item.stickers().count(), item.tradable_after(), item.storage_unit(), item.position(), item.owner());
    }
    if let Ok(text) = std::str::from_utf8(data) {
        if let Ok(link) = text.parse::<InspectLink>() {
            let _ = link.to_string();
            if let InspectLink::Embedded(item) = &link {
                let _ = item.details();
            }
        }
        if let Ok(code) = text.parse::<ShareCode>() {
            let _ = code.to_string();
        }
    }
});
