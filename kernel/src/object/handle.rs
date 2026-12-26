use alloc::collections::btree_map::BTreeMap;

pub use vespertine_abi::{
    AccessRights,
    HandleID,
};

use crate::object::invoke::InvocationError;
use crate::object::{
    HandleAuthority,
    HandleEntry,
    InvocationResult,
    KObj,
};

#[derive(Debug)]
pub struct HandleTable {
    pub entries: BTreeMap<HandleID, HandleEntry>,
    next_id: usize,
    sealed: bool,
}

impl HandleTable {
    pub const fn new() -> Self { Self { entries: BTreeMap::new(), next_id: 100, sealed: false } }

    pub fn insert(&mut self, object: KObj, rights: AccessRights) -> HandleID { self.insert_entry(HandleEntry::direct(object, rights)) }

    pub fn insert_entry(&mut self, entry: HandleEntry) -> HandleID {
        let id = HandleID(self.next_id);
        self.next_id += 1;
        self.entries.insert(id, entry);
        id
    }

    pub fn insert_at(&mut self, id: HandleID, object: KObj, rights: AccessRights) {
        self.insert_entry_at(id, HandleEntry::direct(object, rights));
    }

    pub fn insert_entry_at(&mut self, id: HandleID, entry: HandleEntry) {
        self.entries.insert(id, entry);
        if id.0 >= self.next_id {
            self.next_id = id.0 + 1;
        }
    }

    pub fn duplicate(&mut self, id: HandleID, requested_rights: AccessRights) -> InvocationResult<HandleID> {
        self.duplicate_with_descendants(id, requested_rights, AccessRights::new())
    }

    pub fn duplicate_with_descendants(&mut self, id: HandleID, rights: AccessRights, descendant_rights: AccessRights) -> InvocationResult<HandleID> {
        let entry = self.get(&id).ok_or(InvocationError::InvalidHandle)?.attenuated(rights, descendant_rights)?;
        Ok(self.insert_entry(entry))
    }

    pub fn duplicate_same(&mut self, id: HandleID) -> InvocationResult<HandleID> {
        let entry = self.get(&id).ok_or(InvocationError::InvalidHandle)?;
        let entry = entry.derive(entry.authority)?;
        Ok(self.insert_entry(entry))
    }

    pub fn sealed(&self) -> bool { self.sealed }

    pub fn seal(&mut self) { self.sealed = true; }

    pub fn get(&self, id: &HandleID) -> Option<&HandleEntry> { self.entries.get(id) }

    pub fn remove(&mut self, id: HandleID) -> InvocationResult<HandleEntry> {
        self.entries.remove(&id).ok_or(InvocationError::InvalidHandle)
    }

    pub fn close(&mut self, id: HandleID) -> InvocationResult<(), InvocationError> { self.remove(id).map(drop) }

    pub fn resolve_entry(&self, id: HandleID, required: AccessRights) -> InvocationResult<&HandleEntry> {
        let entry = self.entries.get(&id).ok_or(InvocationError::InvalidHandle)?;
        if !entry.authority.rights.contains(required) {
            return Err(InvocationError::AccessDenied);
        }
        Ok(entry)
    }

    pub fn resolve(&self, id: HandleID, required: AccessRights) -> InvocationResult<KObj> {
        let entry = self.resolve_entry(id, required)?;
        Ok(entry.object.clone())
    }

    pub fn insert_entry_foreign(&mut self, entry: HandleEntry) -> Result<HandleID, InvocationError> {
        if self.sealed() {
            return Err(InvocationError::BrokenPipe);
        };
        if !entry.authority.delegation.transferable() {
            return Err(InvocationError::AccessDenied);
        };
        Ok(self.insert_entry(entry))
    }

    pub fn insert_with_authority(&mut self, object: KObj, authority: HandleAuthority) -> HandleID {
        self.insert_entry(HandleEntry::new(object, authority))
    }

    pub fn replace(&mut self, target: HandleID, source: HandleID) -> InvocationResult<HandleEntry> {
        if target == source || !self.entries.contains_key(&target) {
            return Err(InvocationError::InvalidHandle);
        }
        let entry = self.remove(source)?;
        self.entries.insert(target, entry).ok_or(InvocationError::InvalidHandle)
    }
}
