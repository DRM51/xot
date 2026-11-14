use ahash::HashMap;
use std::borrow::Borrow;
use std::hash::Hash;

pub(crate) trait IdIndex<T> {
    fn to_id(index: usize) -> T;
    fn from_id(id: T) -> usize;
}

/// The number of the id at `index` in an [`IdMap`].
///
/// Ids are 32 bits, so one `Xot` has room for 2^32 names, prefixes and
/// namespaces of each kind. Past that this panics: a smaller number would be
/// the id of an earlier entry, and the new entry would read back as that one.
pub(crate) fn id_number(index: usize) -> u32 {
    u32::try_from(index).expect("an Xot has room for 2^32 ids of each kind")
}

#[derive(Debug, Clone)]
pub(crate) struct IdMap<K: Copy + IdIndex<K>, V: Eq + std::hash::Hash + Clone> {
    by_id: Vec<V>,
    by_value: HashMap<V, K>,
}

impl<K: Copy + IdIndex<K>, V: Eq + std::hash::Hash + Clone> IdMap<K, V> {
    pub(crate) fn new() -> Self {
        IdMap {
            by_id: Vec::new(),
            by_value: HashMap::default(),
        }
    }

    pub(crate) fn get_id_mut<Q>(&mut self, value: &Q) -> K
    where
        V: Borrow<Q>,
        Q: Hash + Eq + ToOwned<Owned = V> + ?Sized,
    {
        let id = self.by_value.get(value);
        if let Some(id) = id {
            *id
        } else {
            let id = K::to_id(self.by_id.len());
            let cloned = value.to_owned();
            self.by_value.insert(cloned.clone(), id);
            self.by_id.push(cloned);
            id
        }
    }

    /// The id of `value`, made with `make` if there is none yet, as
    /// `get_id_mut` makes it.
    pub(crate) fn get_id_or_insert_with<Q>(&mut self, value: &Q, make: impl FnOnce() -> V) -> K
    where
        V: Borrow<Q>,
        Q: Hash + Eq + ?Sized,
    {
        if let Some(id) = self.by_value.get(value) {
            *id
        } else {
            let id = K::to_id(self.by_id.len());
            let owned = make();
            self.by_value.insert(owned.clone(), id);
            self.by_id.push(owned);
            id
        }
    }

    pub(crate) fn get_id<Q>(&self, value: &Q) -> Option<K>
    where
        V: Borrow<Q>,
        Q: Hash + Eq + ?Sized,
    {
        self.by_value.get(value).copied()
    }

    #[inline]
    pub(crate) fn get_value(&self, id: K) -> &V {
        &self.by_id[K::from_id(id)]
    }

    /// The number of entries.
    pub(crate) fn len(&self) -> usize {
        self.by_id.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_id_map() {
        #[derive(Debug, Copy, Clone, Eq, PartialEq, Hash)]
        struct Id(u32);

        impl IdIndex<Id> for Id {
            fn to_id(index: usize) -> Id {
                Id(index as u32)
            }

            fn from_id(id: Id) -> usize {
                id.0 as usize
            }
        }

        let mut map = IdMap::<Id, String>::new();
        let id1 = map.get_id_mut("foo");
        let id2 = map.get_id_mut("bar");
        let id3 = map.get_id_mut("foo");
        assert_eq!(id1, id3);
        assert_ne!(id1, id2);
        assert_eq!(map.get_value(id1), &"foo");
        assert_eq!(map.get_value(id2), &"bar");

        let id4 = map.get_id("foo").unwrap();
        assert_eq!(id1, id4);
    }

    // #[test]
    // fn test_id_map_with_cow() {
    //     use std::borrow::Cow;

    //     #[derive(Debug, Copy, Clone, Eq, PartialEq, Hash)]
    //     struct Id(u32);

    //     impl IdIndex<Id> for Id {
    //         fn to_id(index: usize) -> Id {
    //             Id(index as u32)
    //         }

    //         fn from_id(id: Id) -> usize {
    //             id.0 as usize
    //         }
    //     }

    //     let mut map = IdMap::<Id, Cow<'static, str>>::new();
    //     let id1 = map.get_id_mut(Cow::Borrowed("foo"));
    //     let id2 = map.get_id_mut(Cow::Borrowed("bar"));
    //     let id3 = map.get_id_mut(Cow::Borrowed("foo"));
    //     assert_eq!(id1, id3);
    //     assert_ne!(id1, id2);
    //     assert_eq!(map.get_value(id1), "foo");
    //     assert_eq!(map.get_value(id2), "bar");
    // }
}
