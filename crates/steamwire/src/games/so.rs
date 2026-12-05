//! The game coordinators' shared object cache messages (`gcsdk_gcmessages.proto`) and welcome, as one set of
//! types for every game: TF2's name the cache's owner by SteamID64 (`owner`), the Source 2 games' by
//! `CMsgSOIDOwner` (`owner_soid`); each message here has both, at the tags each game uses, so one decoder reads
//! them all.

use crate::SteamId;

pub(super) const CREATE: u32 = 21;
pub(super) const UPDATE: u32 = 22;
pub(super) const DESTROY: u32 = 23;
pub(super) const CACHE_SUBSCRIBED: u32 = 24;
pub(super) const CACHE_UNSUBSCRIBED: u32 = 25;
pub(super) const UPDATE_MULTIPLE: u32 = 26;
pub(super) const CACHE_SUBSCRIPTION_CHECK: u32 = 27;
pub(super) const CACHE_SUBSCRIPTION_REFRESH: u32 = 28;

/// `CMsgSOIDOwner`: type 1 is an account, by SteamID64.
#[derive(Clone, PartialEq, prost::Message)]
pub(super) struct SoIdOwner {
    #[prost(uint32, optional, tag = "1")]
    pub(super) r#type: Option<u32>,
    #[prost(uint64, optional, tag = "2")]
    pub(super) id: Option<u64>,
}

/// A message about an owner's cache.
pub(super) trait Owned {
    fn owner(&self) -> Option<u64>;
    fn owner_soid(&self) -> Option<&SoIdOwner>;

    /// Whether it is about `account`'s cache.
    fn is_of(&self, account: SteamId) -> bool {
        let id = account.as_u64();
        self.owner() == Some(id) || self.owner_soid().is_some_and(|o| o.r#type == Some(1) && o.id == Some(id))
    }
}

macro_rules! owned {
    ($type:ty) => {
        impl Owned for $type {
            fn owner(&self) -> Option<u64> {
                self.owner
            }
            fn owner_soid(&self) -> Option<&SoIdOwner> {
                self.owner_soid.as_ref()
            }
        }
    };
}

/// `CMsgSOCacheSubscribed.SubscribedType`.
#[derive(Clone, PartialEq, prost::Message)]
pub(super) struct SubscribedType {
    #[prost(int32, optional, tag = "1")]
    pub(super) type_id: Option<i32>,
    #[prost(bytes = "vec", repeated, tag = "2")]
    pub(super) object_data: Vec<Vec<u8>>,
}

/// `CMsgSOCacheSubscribed`.
#[derive(Clone, PartialEq, prost::Message)]
pub(super) struct CacheSubscribed {
    #[prost(fixed64, optional, tag = "1")]
    pub(super) owner: Option<u64>,
    #[prost(message, repeated, tag = "2")]
    pub(super) objects: Vec<SubscribedType>,
    #[prost(fixed64, optional, tag = "3")]
    pub(super) version: Option<u64>,
    #[prost(message, optional, tag = "4")]
    pub(super) owner_soid: Option<SoIdOwner>,
}
owned!(CacheSubscribed);

/// `CMsgSOCacheUnsubscribed`.
#[derive(Clone, PartialEq, prost::Message)]
pub(super) struct OwnerOnly {
    #[prost(fixed64, optional, tag = "1")]
    pub(super) owner: Option<u64>,
    #[prost(message, optional, tag = "2")]
    pub(super) owner_soid: Option<SoIdOwner>,
}
owned!(OwnerOnly);

/// `CMsgSOCacheSubscriptionCheck`.
#[derive(Clone, PartialEq, prost::Message)]
pub(super) struct SubscriptionCheck {
    #[prost(fixed64, optional, tag = "1")]
    pub(super) owner: Option<u64>,
    #[prost(fixed64, optional, tag = "2")]
    pub(super) version: Option<u64>,
    #[prost(message, optional, tag = "3")]
    pub(super) owner_soid: Option<SoIdOwner>,
}
owned!(SubscriptionCheck);

/// `CMsgSOSingleObject`.
#[derive(Clone, PartialEq, prost::Message)]
pub(super) struct SingleObject {
    #[prost(fixed64, optional, tag = "1")]
    pub(super) owner: Option<u64>,
    #[prost(int32, optional, tag = "2")]
    pub(super) type_id: Option<i32>,
    #[prost(bytes = "vec", optional, tag = "3")]
    pub(super) object_data: Option<Vec<u8>>,
    #[prost(fixed64, optional, tag = "4")]
    pub(super) version: Option<u64>,
    #[prost(message, optional, tag = "5")]
    pub(super) owner_soid: Option<SoIdOwner>,
}
owned!(SingleObject);

/// `CMsgSOMultipleObjects.SingleObject`.
#[derive(Clone, PartialEq, prost::Message)]
pub(super) struct ObjectOfMany {
    #[prost(int32, optional, tag = "1")]
    pub(super) type_id: Option<i32>,
    #[prost(bytes = "vec", optional, tag = "2")]
    pub(super) object_data: Option<Vec<u8>>,
}

/// `CMsgSOMultipleObjects`: TF2's `objects` are the Source 2 games' `objects_modified`.
#[derive(Clone, PartialEq, prost::Message)]
pub(super) struct MultipleObjects {
    #[prost(fixed64, optional, tag = "1")]
    pub(super) owner: Option<u64>,
    #[prost(message, repeated, tag = "2")]
    pub(super) modified: Vec<ObjectOfMany>,
    #[prost(fixed64, optional, tag = "3")]
    pub(super) version: Option<u64>,
    #[prost(message, repeated, tag = "4")]
    pub(super) added: Vec<ObjectOfMany>,
    #[prost(message, repeated, tag = "5")]
    pub(super) removed: Vec<ObjectOfMany>,
    #[prost(message, optional, tag = "6")]
    pub(super) owner_soid: Option<SoIdOwner>,
}
owned!(MultipleObjects);

/// `CMsgSOCacheSubscriptionRefresh`.
pub(super) fn refresh(account: SteamId) -> OwnerOnly {
    OwnerOnly {
        owner: Some(account.as_u64()),
        owner_soid: Some(SoIdOwner { r#type: Some(1), id: Some(account.as_u64()) }),
    }
}

/// `CMsgClientWelcome`: TF2's has only the first two.
#[derive(Clone, PartialEq, prost::Message)]
pub(super) struct Welcome {
    #[prost(uint32, optional, tag = "1")]
    pub(super) version: Option<u32>,
    #[prost(bytes = "vec", optional, tag = "2")]
    pub(super) game_data: Option<Vec<u8>>,
    #[prost(message, repeated, tag = "3")]
    pub(super) outofdate_subscribed_caches: Vec<CacheSubscribed>,
    #[prost(message, repeated, tag = "4")]
    pub(super) uptodate_subscribed_caches: Vec<SubscriptionCheck>,
}

/// `CMsgConnectionStatus`.
#[derive(Clone, PartialEq, prost::Message)]
pub(super) struct ConnectionStatus {
    #[prost(int32, optional, tag = "1")]
    pub(super) status: Option<i32>,
}
